//! The Field Lineage metadata loader (`loadLineage`, `FLD:114-189`): the tables of one schema with
//! their columns and foreign keys, the DDL of its views, and the query history, in Vue's order.
//!
//! Every backend call runs on `services::runtime()` ([`CoreLineageBackend`]); the futures are awaited
//! from a GPUI foreground task. The [`Sequencer`] is checked after every await and a stale load stops
//! issuing work (`Ok(None)`), so a cancel or a newer load applies nothing. A table, view or history
//! that fails is skipped and counted, never fatal. Logs carry ids and counts only.

use dbx_core::models::connection::ConnectionConfig;
use dbx_core::types::TableInfo;
use futures::future::{join_all, LocalBoxFuture};

use super::lineage_logic::{
    analyze_field_lineage, LineageHistory, LineageResult, LineageTable, LineageTarget, LineageView,
};
use crate::query::executor::Executor;
use crate::services::{boxed_future, Services};
use crate::structure::metadata::{Sequencer, StructureMetadataBackend, StructureTarget};
use crate::structure::runtime::CoreStructureBackend;

/// `MAX_TABLES` (`FLD:48`).
pub const MAX_TABLES: usize = 180;
/// `MAX_VIEW_DDLS` (`FLD:49`).
pub const MAX_VIEW_DDLS: usize = 60;
/// `BATCH_SIZE` (`FLD:50`): tables read at once.
pub const BATCH_SIZE: usize = 6;
/// `api.loadHistory(200, 0)` (`FLD:170`).
pub const HISTORY_LIMIT: usize = 200;

/// One history row, as the lineage reads it (`HistoryEntry` without the columns it ignores).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryRow {
    pub id: String,
    pub database: String,
    pub sql: String,
    pub executed_at: String,
}

/// What the loader asks of the app: the structure metadata calls, a table's DDL and the history.
pub trait LineageBackend {
    fn meta(&self) -> &dyn StructureMetadataBackend;
    /// `api.getTableDdl(connectionId, database, schema, name)` (`FLD:161`); the target's
    /// `table_name` is the object.
    fn table_ddl(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<String, String>>;
    /// `api.loadHistory(limit, 0)`: the newest rows first.
    fn history(&self, limit: usize) -> LocalBoxFuture<'static, Result<Vec<HistoryRow>, String>>;
}

/// The dbx-core backend: structure calls through [`CoreStructureBackend`], DDL and history on the runtime.
#[derive(Clone)]
pub struct CoreLineageBackend {
    inner: CoreStructureBackend,
    services: Services,
}

impl CoreLineageBackend {
    pub fn new(services: Services, executor: Executor) -> Self {
        Self { inner: CoreStructureBackend::new(services.clone(), executor), services }
    }
}

impl LineageBackend for CoreLineageBackend {
    fn meta(&self) -> &dyn StructureMetadataBackend {
        &self.inner
    }

    fn table_ddl(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<String, String>> {
        let (id, database, schema, table) =
            (t.connection_id.clone(), t.database.clone(), t.metadata_schema.clone(), t.table_name.clone());
        self.inner.run(&t.connection_id, move |state| async move {
            boxed_future(|| dbx_core::schema::get_table_ddl_core(&state, &id, &database, &schema, &table, None)).await
        })
    }

    fn history(&self, limit: usize) -> LocalBoxFuture<'static, Result<Vec<HistoryRow>, String>> {
        let storage = self.services.storage.clone();
        Box::pin(async move {
            let runtime = crate::services::runtime()?;
            let entries = runtime
                .spawn(async move { storage.load_history_entries(limit, 0, None).await })
                .await
                .map_err(|error| format!("history task failed: {error}"))??;
            Ok(entries
                .into_iter()
                .map(|entry| HistoryRow {
                    id: entry.id,
                    database: entry.database,
                    sql: entry.sql,
                    executed_at: entry.executed_at,
                })
                .collect())
        })
    }
}

#[derive(Clone, Debug)]
pub struct LineageRequest {
    pub config: ConnectionConfig,
    pub database: String,
    /// The prefill schema; empty or `None` falls back to the database (`FLD:128`).
    pub schema: Option<String>,
    pub table: String,
    pub column: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineageProgress {
    pub done: usize,
    pub total: usize,
}

/// `prioritizeTargetTable` (`FLD:195-197`): the target table first, the rest in their order.
pub fn prioritize_target_table(tables: Vec<TableInfo>, target_table: &str) -> Vec<TableInfo> {
    let (mut target, rest): (Vec<_>, Vec<_>) = tables.into_iter().partition(|table| table.name == target_table);
    target.extend(rest);
    target
}

/// A table's metadata target; the schema is raw, as Vue passes it (`FLD:128-140`).
fn table_target(req: &LineageRequest, schema: &str, table: &str) -> StructureTarget {
    let mut target = StructureTarget::from_config(&req.config, &req.database, None, Some(schema), table);
    target.metadata_schema = schema.to_string();
    target
}

/// `columns` then `foreign_keys`, one after the other; any error is an empty entry (`FLD:139-149`).
async fn load_table(
    backend: &dyn LineageBackend,
    req: &LineageRequest,
    schema: &str,
    name: &str,
) -> (LineageTable, bool) {
    let target = table_target(req, schema, name);
    let loaded = async {
        let columns = backend.meta().columns(&target).await?;
        let foreign_keys = backend.meta().foreign_keys(&target).await?;
        Ok::<_, String>((columns, foreign_keys))
    }
    .await;
    match loaded {
        Ok((columns, foreign_keys)) => (
            LineageTable {
                schema: Some(schema.to_string()),
                name: name.to_string(),
                columns: columns.into_iter().map(|column| column.name).collect(),
                foreign_keys,
            },
            false,
        ),
        Err(_) => (
            LineageTable {
                schema: Some(schema.to_string()),
                name: name.to_string(),
                columns: Vec::new(),
                foreign_keys: Vec::new(),
            },
            true,
        ),
    }
}

/// `loadLineage` (`FLD:114-189`) in Vue's order. `on_progress` gets the total as soon as it is known
/// (`done: 0`), then after every batch, view and the history. `Ok(None)` is a stale load (cancelled
/// or superseded); `Err` is the text the dialog shows (`FLD:150-152`, the connect or the table list).
pub async fn load_lineage(
    backend: &dyn LineageBackend,
    req: &LineageRequest,
    sequencer: &Sequencer,
    id: u64,
    on_progress: &mut dyn FnMut(LineageProgress),
) -> Result<Option<LineageResult>, String> {
    let connected = backend.meta().ensure_connected(&req.config.id).await;
    if !sequencer.is_current(id) {
        return Ok(None);
    }
    connected?;

    let schema = req.schema.clone().filter(|schema| !schema.is_empty()).unwrap_or_else(|| req.database.clone());
    let listed = backend.meta().list_tables(&table_target(req, &schema, "")).await;
    if !sequencer.is_current(id) {
        return Ok(None);
    }
    let infos: Vec<TableInfo> = prioritize_target_table(listed?, &req.table).into_iter().take(MAX_TABLES).collect();
    let view_infos: Vec<&TableInfo> =
        infos.iter().filter(|table| table.table_type.to_uppercase().contains("VIEW")).take(MAX_VIEW_DDLS).collect();
    let total = infos.len() + view_infos.len() + 1;
    let mut done = 0;
    on_progress(LineageProgress { done, total });

    let mut tables = Vec::with_capacity(infos.len());
    let mut failed_tables = 0;
    for batch in infos.chunks(BATCH_SIZE) {
        if !sequencer.is_current(id) {
            return Ok(None);
        }
        let loaded = join_all(batch.iter().map(|table| load_table(backend, req, &schema, &table.name))).await;
        if !sequencer.is_current(id) {
            return Ok(None);
        }
        for (table, failed) in loaded {
            failed_tables += usize::from(failed);
            tables.push(table);
        }
        done += batch.len();
        on_progress(LineageProgress { done, total });
    }

    let mut views = Vec::new();
    let mut skipped_views = 0;
    for view in view_infos {
        if !sequencer.is_current(id) {
            return Ok(None);
        }
        let ddl = backend.table_ddl(&table_target(req, &schema, &view.name)).await;
        if !sequencer.is_current(id) {
            return Ok(None);
        }
        match ddl {
            Ok(ddl) => views.push(LineageView { schema: Some(schema.clone()), name: view.name.clone(), ddl }),
            // Some drivers do not expose view DDL consistently (`FLD:163-165`): the rest stays usable.
            Err(_) => skipped_views += 1,
        }
        done += 1;
        on_progress(LineageProgress { done, total });
    }

    if !sequencer.is_current(id) {
        return Ok(None);
    }
    let history = backend.history(HISTORY_LIMIT).await;
    if !sequencer.is_current(id) {
        return Ok(None);
    }
    // `await api.loadHistory(...)` throws into the catch: the dialog error (`FLD:170`, `:184-185`).
    let histories: Vec<LineageHistory> = history?
        .into_iter()
        .filter(|row| row.database.is_empty() || row.database == req.database)
        .map(|row| LineageHistory {
            id: row.id,
            sql: row.sql,
            executed_at: Some(row.executed_at).filter(|at| !at.is_empty()),
        })
        .collect();
    on_progress(LineageProgress { done: done + 1, total });

    if failed_tables > 0 || skipped_views > 0 {
        eprintln!("DBX_GPUI lineage-load-partial id={id} failed_tables={failed_tables} skipped_views={skipped_views} total={total}");
    }
    let target = LineageTarget { schema: Some(schema), table: req.table.clone(), column: req.column.clone() };
    Ok(Some(analyze_field_lineage(&target, &tables, &views, &histories)))
}
