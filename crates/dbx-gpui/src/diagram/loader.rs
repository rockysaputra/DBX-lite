//! The diagram metadata loader (`loadDiagram` / `loadTableDiagramData`, `SDD:1348-1470`): the tables
//! of a scope with their columns, foreign keys and indexes, in sequential batches, with progress.
//!
//! No cache (R3): every call goes straight to the backend. A superseded load applies nothing (R11):
//! the [`Sequencer`] is checked after every await, a stale load stops issuing batches, and requests
//! already spawned finish with their results dropped. Logs carry counts only.

use std::cmp::Ordering;

use dbx_core::models::connection::ConnectionConfig;
use futures::future::join_all;

use super::model::{locale_compare, DiagramTable};
use crate::structure::metadata::{Sequencer, StructureMetadataBackend, StructureTarget};

/// `METADATA_BATCH_SIZE` (`SDD:293`): tables loaded at once. Each runs three calls, so at most 12
/// requests are in flight.
pub const METADATA_BATCH_SIZE: usize = 4;

#[derive(Clone, Debug)]
pub struct DiagramLoadRequest {
    pub config: ConnectionConfig,
    pub database: String,
    /// Selected schemas when schema-aware, else `[database]` (`SDD:1392`). Used raw as the query schema.
    pub query_schemas: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadProgress {
    pub loaded: usize,
    pub total: usize,
}

#[derive(Clone, Debug)]
pub struct LoadedDiagram {
    pub tables: Vec<DiagramTable>,
    pub failed_table_count: usize,
}

#[derive(Clone, Debug)]
pub enum LoadEnd {
    Done(LoadedDiagram),
    /// The sequencer moved on: nothing was applied.
    Stale,
}

/// The metadata target of one table. The schema is the raw query schema (`SDD:1349-1352`):
/// `object_tree_query_schema` can return `""` where Vue sends the schema untouched.
fn table_target(req: &DiagramLoadRequest, schema: &str, table: &str) -> StructureTarget {
    let mut target = StructureTarget::from_config(&req.config, &req.database, None, Some(schema), table);
    target.metadata_schema = schema.to_string();
    target
}

/// `loadTableDiagramData` (`SDD:1348-1380`): `(table, failed)`. A columns error counts as failed and
/// yields an empty table; foreign key and index errors are `[]` and not counted.
async fn load_table(
    backend: &dyn StructureMetadataBackend,
    req: &DiagramLoadRequest,
    schema: &str,
    name: &str,
) -> (DiagramTable, bool) {
    let target = table_target(req, schema, name);
    let (columns, foreign_keys, indexes) =
        futures::join!(backend.columns(&target), backend.foreign_keys(&target), backend.indexes(&target));
    let (columns, failed) = match columns {
        Ok(columns) => (columns, false),
        Err(_) => (Vec::new(), true),
    };
    let (foreign_keys, indexes) =
        if failed { (Vec::new(), Vec::new()) } else { (foreign_keys.unwrap_or_default(), indexes.unwrap_or_default()) };
    (DiagramTable { name: name.to_string(), schema: Some(schema.to_string()), columns, foreign_keys, indexes }, failed)
}

/// `loadDiagram` (`SDD:1382-1470`) without the draft, layer and position steps. `Err` is the
/// connect failure text (`SDD:1459`). A stale id returns [`LoadEnd::Stale`] and calls `on_progress`
/// no more.
pub async fn load_diagram(
    backend: &dyn StructureMetadataBackend,
    req: &DiagramLoadRequest,
    sequencer: &Sequencer,
    id: u64,
    on_progress: &mut dyn FnMut(LoadProgress),
) -> Result<LoadEnd, String> {
    let connected = backend.ensure_connected(&req.config.id).await;
    if !sequencer.is_current(id) {
        return Ok(LoadEnd::Stale);
    }
    connected?;

    // Every schema's table list at once; a failing schema is `[]` (`SDD:1394-1403`).
    let lists = join_all(req.query_schemas.iter().map(|schema| async move {
        let target = table_target(req, schema, "");
        match backend.list_tables(&target).await {
            Ok(list) => list
                .into_iter()
                .filter(|table| table.table_type != "VIEW" && table.table_type != "MATERIALIZED_VIEW")
                .map(|table| (table.name, schema.clone()))
                .collect::<Vec<_>>(),
            Err(_) => Vec::new(),
        }
    }))
    .await;
    if !sequencer.is_current(id) {
        return Ok(LoadEnd::Stale);
    }
    let mut base: Vec<(String, String)> = lists.into_iter().flatten().collect();
    base.sort_by(|a, b| match locale_compare(&a.1, &b.1) {
        Ordering::Equal => locale_compare(&a.0, &b.0),
        other => other,
    });
    let total = base.len();
    // `0/N` as soon as the table list is known (`SDD:1415`), before the first batch lands.
    on_progress(LoadProgress { loaded: 0, total });

    let mut tables = Vec::with_capacity(total);
    let mut failed_table_count = 0;
    for batch in base.chunks(METADATA_BATCH_SIZE) {
        if !sequencer.is_current(id) {
            return Ok(LoadEnd::Stale);
        }
        let results = join_all(batch.iter().map(|(name, schema)| load_table(backend, req, schema, name))).await;
        if !sequencer.is_current(id) {
            return Ok(LoadEnd::Stale);
        }
        for (table, failed) in results {
            failed_table_count += usize::from(failed);
            tables.push(table);
        }
        on_progress(LoadProgress { loaded: tables.len(), total });
    }
    if !sequencer.is_current(id) {
        return Ok(LoadEnd::Stale);
    }
    if failed_table_count > 0 {
        eprintln!("DBX_GPUI diagram-load-partial id={id} failed={failed_table_count} total={total}");
    }
    Ok(LoadEnd::Done(LoadedDiagram { tables, failed_table_count }))
}
