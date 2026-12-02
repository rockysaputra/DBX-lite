//! Table metadata for table-data tabs and editable query results: Vue's
//! `lib/metadata/tableMetadataCache.ts` (`TableMetadata`, `tableMetadataScope`, `loadTableMetadata`,
//! `invalidateTableMetadataCache`, `tableMetadataToDataTabMeta`).
//!
//! [`TableMeta`] is the stable shape later tasks consume (the data tab, `build_save_options`, the
//! query-result save target). [`TableMetaCache`] is a GPUI global: loads run on
//! `services::runtime()`, are cached for [`TABLE_METADATA_CACHE_TTL_MS`] per scope, de-duplicated
//! while in flight, and dropped when an invalidation crosses them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dbx_core::data_grid_sql::{DataGridColumnInfo, DataGridTableMeta};
use dbx_core::db::{ColumnInfo, IndexInfo};
use dbx_core::models::connection::DatabaseType;
use futures::future::{BoxFuture, FutureExt, Shared};
use gpui_kit::Global;

use crate::grid::{HeaderMeta, IndexKind};
use crate::services::{boxed_future, Services};

use super::capabilities::editable_row_identifier_columns;

/// `TABLE_METADATA_CACHE_TTL_MS` (`tableMetadataCache.ts:8`).
pub const TABLE_METADATA_CACHE_TTL_MS: u64 = 30_000;
/// `TABLE_METADATA_CACHE_MAX_ENTRIES` (`tableMetadataCache.ts:9`).
pub const TABLE_METADATA_CACHE_MAX_ENTRIES: usize = 120;

/// Vue `TableMetadata` / `QueryTab["tableMeta"]`: one table's columns, indexes and row identity.
#[derive(Clone, Debug)]
pub struct TableMeta {
    pub catalog: Option<String>,
    pub database: String,
    /// `schema || undefined`: `None` when the request had no schema.
    pub schema: Option<String>,
    pub table_name: String,
    /// The tree node's table type (`TABLE`, `VIEW`, ...); empty when unknown (Vue `undefined`).
    pub table_type: String,
    pub columns: Vec<ColumnInfo>,
    pub indexes: Vec<IndexInfo>,
    /// `editableRowIdentifierColumns(dbType, columns, indexes, tableType)` at load time.
    pub primary_keys: Vec<String>,
}

/// How a table-data or query-result grid uses the header metadata (`DataGrid.vue` `context`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderContext {
    TableData,
    Results,
}

impl TableMeta {
    /// `table_type` as Vue's optional `tableType`, for the capability helpers.
    pub fn table_type(&self) -> Option<&str> {
        Some(self.table_type.as_str()).filter(|value| !value.is_empty())
    }

    /// The `tableMeta` Vue sends to `prepareDataGridSave` (`UE:1529`): Tauri deserialises the
    /// `QueryTab.tableMeta` object into core's `DataGridTableMeta`.
    pub fn to_save_meta(&self) -> DataGridTableMeta {
        DataGridTableMeta {
            catalog: self.catalog.clone(),
            database: Some(self.database.clone()),
            schema: self.schema.clone(),
            table_name: self.table_name.clone(),
            primary_keys: self.primary_keys.clone(),
            columns: Some(
                self.columns
                    .iter()
                    .map(|column| DataGridColumnInfo {
                        name: column.name.clone(),
                        data_type: column.data_type.clone(),
                        is_nullable: column.is_nullable,
                        is_primary_key: column.is_primary_key,
                        column_default: column.column_default.clone(),
                        extra: column.extra.clone(),
                    })
                    .collect(),
            ),
        }
    }

    /// Header metadata of a table-data grid (`context = "table-data"`, no source columns).
    pub fn header_meta(&self, result_columns: &[String]) -> HeaderMeta {
        self.header_meta_for(result_columns, None, HeaderContext::TableData)
    }

    /// Header metadata per result column, in result-column order:
    /// - comments: `resolvedColumnComment` without ordinal comments (`DG:709-722`, `:766-771`,
    ///   `dataGridColumnCommentFor`: source name, its lower case, result name, its lower case);
    /// - index kinds: `buildColumnIndexMap(indexes, primaryKeyColumnNames)` looked up by
    ///   `columnIndexNameKey(resultColumn)` (`DG:736-743`, `dataGridColumnIndexIcon.ts:10-28`);
    /// - nullable: `resolveDataGridColumnNullability` (only the results context, `DG:787-790`)
    ///   over `resolveDataGridColumnsByResultIndex`;
    /// - full types: `columnTypeMap.get(resultColumn)` (`DG:684-699`), the metadata label
    ///   `formatMetadataColumnTypeLabel` of `shortTypeName(data_type)`.
    pub fn header_meta_for(
        &self,
        result_columns: &[String],
        source_columns: Option<&[Option<String>]>,
        context: HeaderContext,
    ) -> HeaderMeta {
        let mut comment_by_name: HashMap<String, &str> = HashMap::new();
        for column in &self.columns {
            if let Some(comment) = column.comment.as_deref().filter(|comment| !comment.is_empty()) {
                comment_by_name.insert(column.name.clone(), comment);
            }
        }
        for column in &self.columns {
            if let Some(comment) = column.comment.as_deref().filter(|comment| !comment.is_empty()) {
                comment_by_name.entry(column.name.to_lowercase()).or_insert(comment);
            }
        }
        let index_map = self.column_index_map();
        let by_result = columns_by_result_index(result_columns, source_columns, &self.columns);
        let comments = result_columns
            .iter()
            .enumerate()
            .map(|(index, column)| {
                let source = source_columns.and_then(|sources| sources.get(index).cloned().flatten());
                comment_for(&comment_by_name, column, source.as_deref()).unwrap_or_default()
            })
            .collect();
        let index_kinds = result_columns.iter().map(|column| index_map.get(&index_name_key(column)).copied()).collect();
        let nullable = by_result
            .iter()
            .map(|column| match context {
                HeaderContext::Results => column.map(|column| column.is_nullable),
                HeaderContext::TableData => None,
            })
            .collect();
        let full_types = result_columns
            .iter()
            .map(|name| {
                self.columns
                    .iter()
                    .rev()
                    .find(|column| &column.name == name)
                    .map(metadata_type_label)
                    .unwrap_or_default()
            })
            .collect();
        HeaderMeta { comments, index_kinds, nullable, full_types }
    }

    /// `buildColumnIndexMap(indexes, primaryKeyColumnNames)`; the primary-key names are
    /// `tableMeta.primaryKeys` plus every `is_primary_key` column (`DG:736-742`).
    fn column_index_map(&self) -> HashMap<String, IndexKind> {
        let mut map = HashMap::new();
        let primary = self
            .primary_keys
            .iter()
            .chain(self.columns.iter().filter(|column| column.is_primary_key).map(|column| &column.name));
        for column in primary {
            let key = index_name_key(column);
            if !key.is_empty() {
                map.insert(key, IndexKind::Primary);
            }
        }
        for index in &self.indexes {
            let kind = if index.is_primary {
                IndexKind::Primary
            } else if index.is_unique {
                IndexKind::Unique
            } else {
                IndexKind::Index
            };
            for column in &index.columns {
                let key = index_name_key(column);
                if key.is_empty() {
                    continue;
                }
                let replace = map.get(&key).is_none_or(|existing| index_priority(kind) > index_priority(*existing));
                if replace {
                    map.insert(key, kind);
                }
            }
        }
        map
    }
}

/// `tableMetadataToDataTabMeta(metadata, overrides)` (`tableMetadataCache.ts:268`): an override
/// object replaces the schema even when its `schema` is absent.
pub fn to_data_tab_meta(meta: &TableMeta, schema_override: Option<Option<String>>) -> TableMeta {
    let mut out = meta.clone();
    if let Some(schema) = schema_override {
        out.schema = schema;
    }
    out
}

fn index_priority(kind: IndexKind) -> u8 {
    match kind {
        IndexKind::Primary => 3,
        IndexKind::Unique => 2,
        IndexKind::Index => 1,
    }
}

/// `columnIndexNameKey` (`dataGridColumnIndexIcon.ts:6`).
fn index_name_key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// `dataGridColumnCommentFor` (`dataGridColumnLookup.ts:27-35`).
fn comment_for(map: &HashMap<String, &str>, column: &str, source: Option<&str>) -> Option<String> {
    let source = source.filter(|value| !value.is_empty());
    let keys = [
        source.map(str::to_owned),
        source.map(str::to_lowercase),
        Some(column.to_owned()),
        Some(column.to_lowercase()),
    ];
    keys.into_iter().flatten().filter(|key| !key.is_empty()).find_map(|key| {
        map.get(&key).map(|comment| comment.trim()).filter(|comment| !comment.is_empty()).map(str::to_owned)
    })
}

/// `resolveDataGridColumnsByResultIndex` (`dataGridColumnMetadata.ts:10-20`).
fn columns_by_result_index<'a>(
    result_columns: &[String],
    source_columns: Option<&[Option<String>]>,
    table_columns: &'a [ColumnInfo],
) -> Vec<Option<&'a ColumnInfo>> {
    let mut by_name: HashMap<String, &ColumnInfo> = HashMap::new();
    for column in table_columns {
        by_name.entry(column.name.to_lowercase()).or_insert(column);
    }
    result_columns
        .iter()
        .enumerate()
        .map(|(index, result)| {
            let name = match source_columns {
                Some(sources) => sources.get(index).cloned().flatten(),
                None => Some(result.clone()),
            };
            name.filter(|name| !name.is_empty()).and_then(|name| by_name.get(&name.to_lowercase()).copied())
        })
        .collect()
}

/// `columnTypeMap` value (`DG:688-696`): `formatMetadataColumnTypeLabel` over `shortTypeName`.
fn metadata_type_label(column: &ColumnInfo) -> String {
    let short = crate::grid::header_type_text(Some(&column.data_type));
    format_metadata_column_type_label(
        &short,
        column.character_maximum_length,
        column.numeric_precision,
        column.numeric_scale,
    )
}

/// `formatMetadataColumnTypeLabel` (`dataGridColumnType.ts:46-56`).
fn format_metadata_column_type_label(
    data_type: &str,
    character_maximum_length: Option<i32>,
    numeric_precision: Option<i32>,
    numeric_scale: Option<i32>,
) -> String {
    let name = data_type.trim();
    if name.is_empty() || ends_with_parenthesised(name) {
        return name.to_owned();
    }
    if let Some(length) = character_maximum_length.filter(|length| *length > 0) {
        if is_character_length_type(name) {
            return format!("{name}({length})");
        }
    }
    if let Some(precision) = numeric_precision {
        if name.eq_ignore_ascii_case("numeric") || name.eq_ignore_ascii_case("decimal") {
            return format!("{name}({precision},{})", numeric_scale.unwrap_or(0));
        }
    }
    name.to_owned()
}

/// `/\([^)]*\)\s*$/`.
fn ends_with_parenthesised(name: &str) -> bool {
    let trimmed = name.trim_end();
    trimmed.ends_with(')')
        && trimmed[..trimmed.len() - 1].rfind(['(', ')']).is_some_and(|at| trimmed.as_bytes()[at] == b'(')
}

/// `CHARACTER_LENGTH_TYPE_PATTERN` (`dataGridColumnType.ts:36`).
fn is_character_length_type(name: &str) -> bool {
    let words: Vec<String> = name.split_whitespace().map(str::to_lowercase).collect();
    let joined = words.join(" ");
    matches!(
        joined.as_str(),
        "char"
            | "varchar"
            | "nchar"
            | "nvarchar"
            | "varchar2"
            | "nvarchar2"
            | "character"
            | "character varying"
            | "national character"
            | "national character varying"
    ) && words.len() == name.split(|c: char| c.is_whitespace()).filter(|part| !part.is_empty()).count()
}

// ---------------------------------------------------------------------------------------------
// The loader
// ---------------------------------------------------------------------------------------------

/// Vue `TableMetadataRequest` (`tableMetadataCache.ts:23-34`), from the P2.3 tree node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableMetaRequest {
    pub connection_id: String,
    pub database: String,
    /// `schema ?? ""`: the tree node's schema, empty when the database has none.
    pub schema: String,
    pub table_name: String,
    /// `None` is Vue's `undefined` (left out of the scope key); `Some("")` is kept.
    pub table_type: Option<String>,
    pub db_type: Option<DatabaseType>,
    pub driver_profile: Option<String>,
    pub catalog: Option<String>,
}

impl TableMetaRequest {
    /// `tableMetadataScope(request).driverProfile`: `driverProfile || databaseType`.
    fn scope_driver_profile(&self) -> Option<String> {
        self.driver_profile
            .clone()
            .filter(|profile| !profile.is_empty())
            .or_else(|| self.db_type.map(|db| db.as_str().to_owned()))
    }

    /// `metadataScopeKey(tableMetadataScope(request))` (`tableMetadataCache.ts:156`,
    /// `metadataLoadScope.ts:85`): the JSON of the scope's defined entries, sorted by key.
    pub fn scope_key(&self) -> String {
        use serde_json::{json, Value};
        let mut entries: Vec<Value> =
            vec![json!(["connectionId", self.connection_id]), json!(["database", self.database])];
        if let Some(profile) = self.scope_driver_profile() {
            entries.push(json!(["driverProfile", profile]));
        }
        if let Some(catalog) = self.catalog.as_deref().filter(|catalog| !catalog.is_empty()) {
            entries.push(json!(["extra", { "catalog": catalog }]));
        }
        entries.push(json!(["kind", "table-metadata"]));
        entries.push(json!(["schema", self.schema]));
        entries.push(json!(["tableName", self.table_name]));
        if let Some(table_type) = &self.table_type {
            entries.push(json!(["tableType", table_type]));
        }
        Value::Array(entries).to_string()
    }
}

/// How a [`TableMetaCache::load`] was served (Vue `MetadataLoadCacheStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheStatus {
    /// A cached entry younger than the TTL.
    Hit,
    /// Loaded: nothing was cached.
    Miss,
    /// Loaded: the cached entry was older than the TTL (Vue drops it and loads, `metadataResultCache.ts:62-63`).
    Stale,
}

/// What one load fetches: `get_columns` and `list_indexes` (indexes degrade to `[]`).
pub type FetchResult = Result<(Vec<ColumnInfo>, Vec<IndexInfo>), String>;
type SharedLoad = Shared<BoxFuture<'static, Result<Arc<TableMeta>, String>>>;

/// The fields Vue's `invalidateTableMetadataCache({ connectionId, database, schema, tableName })`
/// matches on (`metadataCacheInvalidationMatcher`, `metadataResultCache.ts:24-47`): the scope's
/// table type, driver profile and catalog are not compared.
type TableScope = (String, String, String, String);

fn table_scope(req: &TableMetaRequest) -> TableScope {
    (req.connection_id.clone(), req.database.clone(), req.schema.clone(), req.table_name.clone())
}

struct Entry {
    meta: Arc<TableMeta>,
    loaded_at: Instant,
    connection_id: String,
    table: TableScope,
}

struct InFlight {
    future: SharedLoad,
    generation: u64,
    connection_id: String,
    table: TableScope,
}

#[derive(Default)]
struct Inner {
    entries: HashMap<String, Entry>,
    in_flight: HashMap<String, InFlight>,
    /// Bumped by every invalidation; a load writes back only if it is unchanged
    /// (Vue's per-scope invalidation stamps, `tableMetadataCache.ts:118-150`).
    generation: u64,
    /// The generation at which each in-flight scope was last invalidated; cleared when no load is active.
    invalidated_at: HashMap<String, u64>,
    /// Loads started and not yet finished (orphaned ones included).
    active: usize,
}

/// Vue's module-level table metadata cache, as a GPUI global. Cloning shares the cache.
#[derive(Clone, Default)]
pub struct TableMetaCache {
    inner: Arc<Mutex<Inner>>,
}

impl Global for TableMetaCache {}

impl TableMetaCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn ttl() -> Duration {
        Duration::from_millis(TABLE_METADATA_CACHE_TTL_MS)
    }

    /// `getCachedTableMetadata` without stale hits: the entry if it is younger than 30 s at `now`.
    pub fn cached(&self, req: &TableMetaRequest, now: Instant) -> Option<Arc<TableMeta>> {
        let inner = self.inner.lock().ok()?;
        let entry = inner.entries.get(&req.scope_key())?;
        (now.saturating_duration_since(entry.loaded_at) <= Self::ttl()).then(|| entry.meta.clone())
    }

    /// `loadTableMetadata(request)` (`tableMetadataCache.ts:300-370`): cache first, otherwise one
    /// shared load on `services::runtime()` (`get_columns`, then `list_indexes` when there are
    /// columns; a failing index call reads as `[]`). Await the future from a GPUI task; it never
    /// blocks the foreground thread.
    pub fn load(
        &self,
        services: &Services,
        req: TableMetaRequest,
    ) -> BoxFuture<'static, Result<(Arc<TableMeta>, CacheStatus), String>> {
        let services = services.clone();
        let fetch_req = req.clone();
        self.load_with(req, Instant::now(), move || fetch_on_runtime(services, fetch_req))
    }

    /// [`Self::load`] with the clock and the fetch injected (tests use a fake clock and a scripted fetch).
    pub fn load_with<F>(
        &self,
        req: TableMetaRequest,
        now: Instant,
        fetch: impl FnOnce() -> F,
    ) -> BoxFuture<'static, Result<(Arc<TableMeta>, CacheStatus), String>>
    where
        F: std::future::Future<Output = FetchResult> + Send + 'static,
    {
        let key = req.scope_key();
        let mut inner = match self.inner.lock() {
            Ok(inner) => inner,
            Err(_) => return Box::pin(async { Err("table metadata cache is poisoned".to_owned()) }),
        };
        let status = match inner.entries.get(&key) {
            Some(entry) if now.saturating_duration_since(entry.loaded_at) <= Self::ttl() => {
                let meta = entry.meta.clone();
                return Box::pin(async move { Ok((meta, CacheStatus::Hit)) });
            }
            Some(_) => CacheStatus::Stale,
            None => CacheStatus::Miss,
        };
        if let Some(flight) = inner.in_flight.get(&key) {
            let shared = flight.future.clone();
            return Box::pin(async move { shared.await.map(|meta| (meta, status)) });
        }

        let generation = inner.generation;
        inner.active += 1;
        let connection_id = req.connection_id.clone();
        let table = table_scope(&req);
        let entry_table = table.clone();
        let fetch = fetch();
        // The write-back lives inside the shared future, so whichever caller polls it caches the
        // result; a weak handle keeps an unpolled load from holding the cache alive.
        let cache = Arc::downgrade(&self.inner);
        let scope = key.clone();
        let owner = connection_id.clone();
        let build = async move {
            let result = fetch.await.map(|(columns, indexes)| {
                let primary_keys =
                    editable_row_identifier_columns(req.db_type, &columns, &indexes, req.table_type.as_deref());
                Arc::new(TableMeta {
                    catalog: req.catalog.clone(),
                    database: req.database.clone(),
                    schema: Some(req.schema.clone()).filter(|schema| !schema.is_empty()),
                    table_name: req.table_name.clone(),
                    table_type: req.table_type.clone().unwrap_or_default(),
                    columns,
                    indexes,
                    primary_keys,
                })
            });
            if let Some(cache) = cache.upgrade() {
                if let Ok(mut inner) = cache.lock() {
                    if inner.in_flight.get(&scope).is_some_and(|flight| flight.generation == generation) {
                        inner.in_flight.remove(&scope);
                    }
                    // Compared before the active count drops (Vue: "must compare before unregister").
                    let crossed = inner.invalidated_at.get(&scope).is_some_and(|at| *at > generation);
                    if let (Ok(meta), false) = (&result, crossed) {
                        inner.entries.insert(
                            scope,
                            Entry { meta: meta.clone(), loaded_at: now, connection_id: owner, table: entry_table },
                        );
                        evict_oldest(&mut inner.entries);
                    }
                    inner.active = inner.active.saturating_sub(1);
                    if inner.active == 0 {
                        inner.invalidated_at.clear();
                    }
                }
            }
            result
        };
        let shared: SharedLoad = build.boxed().shared();
        inner.in_flight.insert(key, InFlight { future: shared.clone(), generation, connection_id, table });
        drop(inner);
        Box::pin(async move { shared.await.map(|meta| (meta, status)) })
    }

    /// `invalidateTableMetadataCache({ connectionId })`: on disconnect, drop the connection's
    /// entries and orphan its in-flight loads (they finish but never write back).
    pub fn invalidate_connection(&self, connection_id: &str) {
        let Ok(mut inner) = self.inner.lock() else { return };
        inner.generation += 1;
        let generation = inner.generation;
        inner.entries.retain(|_, entry| entry.connection_id != connection_id);
        let keys: Vec<String> = inner
            .in_flight
            .iter()
            .filter(|(_, flight)| flight.connection_id == connection_id)
            .map(|(key, _)| key.clone())
            .collect();
        for key in keys {
            inner.in_flight.remove(&key);
            inner.invalidated_at.insert(key, generation);
        }
    }

    /// `clearMetadataRuntimeCacheForDatabase(connectionId, database)` (`closeDatabaseConnection`,
    /// `CS:4073`): every scope of that database; its in-flight loads are orphaned.
    pub fn invalidate_database(&self, connection_id: &str, database: &str) {
        let Ok(mut inner) = self.inner.lock() else { return };
        inner.generation += 1;
        let generation = inner.generation;
        let matches = |table: &TableScope| table.0 == connection_id && table.1 == database;
        inner.entries.retain(|_, entry| !matches(&entry.table));
        let keys: Vec<String> =
            inner.in_flight.iter().filter(|(_, flight)| matches(&flight.table)).map(|(key, _)| key.clone()).collect();
        for key in keys {
            inner.in_flight.remove(&key);
            inner.invalidated_at.insert(key, generation);
        }
    }

    /// `invalidateTableMetadataCache({ connectionId, database, schema, tableName })` (after a
    /// structure change, `TSE:3750`, or a forced reload): every scope of that table, whatever its
    /// table type (`TABLE` / `BASE TABLE`), driver profile or catalog, as Vue's matcher compares
    /// only the fields it is given. In-flight loads of those scopes are orphaned (they finish but
    /// never write back).
    pub fn invalidate_table(&self, req: &TableMetaRequest) {
        let Ok(mut inner) = self.inner.lock() else { return };
        inner.generation += 1;
        let generation = inner.generation;
        let table = table_scope(req);
        inner.entries.retain(|_, entry| entry.table != table);
        let keys: Vec<String> =
            inner.in_flight.iter().filter(|(_, flight)| flight.table == table).map(|(key, _)| key.clone()).collect();
        for key in keys {
            inner.in_flight.remove(&key);
            inner.invalidated_at.insert(key, generation);
        }
    }

    /// R11: `invalidateTableMetadataCache({ connectionId, database, tableName })` after a structure save
    /// (`NT:385`): every scope of that table in every schema (Vue gives no schema dimension, "better to
    /// drop too much"). In-flight loads of those scopes are orphaned.
    pub fn invalidate_table_name(&self, connection_id: &str, database: &str, table_name: &str) {
        let Ok(mut inner) = self.inner.lock() else { return };
        inner.generation += 1;
        let generation = inner.generation;
        let matches = |table: &TableScope| table.0 == connection_id && table.1 == database && table.3 == table_name;
        inner.entries.retain(|_, entry| !matches(&entry.table));
        let keys: Vec<String> =
            inner.in_flight.iter().filter(|(_, flight)| matches(&flight.table)).map(|(key, _)| key.clone()).collect();
        for key in keys {
            inner.in_flight.remove(&key);
            inner.invalidated_at.insert(key, generation);
        }
    }
}

fn evict_oldest(entries: &mut HashMap<String, Entry>) {
    while entries.len() > TABLE_METADATA_CACHE_MAX_ENTRIES {
        let Some(oldest) = entries.iter().min_by_key(|(_, entry)| entry.loaded_at).map(|(key, _)| key.clone()) else {
            break;
        };
        entries.remove(&oldest);
    }
}

/// The fetch half of `loadTableMetadata` on `services::runtime()`, as Tauri's `get_columns` and
/// `list_indexes` commands run it (`commands/schema.rs:367-426`: an external Doris catalog first).
async fn fetch_on_runtime(services: Services, req: TableMetaRequest) -> FetchResult {
    let runtime = crate::services::runtime()?;
    let handle = runtime.spawn(async move {
        let state = services.state.clone();
        // Each dbx-core call is built on the heap (`boxed_future`): this task's poll frame would
        // otherwise hold a copy of all five state machines in an unoptimized build.
        let (id, database, table) = (&req.connection_id, &req.database, &req.table_name);
        let catalog =
            boxed_future(|| dbx_core::schema::resolve_external_doris_catalog(&state, id, req.catalog.as_deref())).await;
        let columns = match &catalog {
            Some(catalog) => {
                boxed_future(|| dbx_core::schema::get_doris_catalog_columns_core(&state, id, catalog, database, table))
                    .await?
            }
            None => {
                boxed_future(|| dbx_core::schema::get_columns_core(&state, id, database, &req.schema, table)).await?
            }
        };
        // `resolveReportedSchema` (`:327-333`): Vastbase / Kingbase without a schema use the
        // schema the column metadata reports for the index lookup.
        let reported =
            matches!(req.db_type.map(DatabaseType::as_str), Some("vastbase" | "kingbase")) && req.schema.is_empty();
        let index_schema = match reported {
            true => columns.iter().find_map(|column| column.resolved_schema.clone()).unwrap_or_default(),
            false => req.schema.clone(),
        };
        let indexes = if columns.is_empty() {
            Vec::new()
        } else {
            let result = match &catalog {
                Some(catalog) => {
                    boxed_future(|| {
                        dbx_core::schema::list_doris_catalog_indexes_core(&state, id, catalog, database, table)
                    })
                    .await
                }
                None => {
                    boxed_future(|| dbx_core::schema::list_indexes_core(&state, id, database, &index_schema, table))
                        .await
                }
            };
            result.unwrap_or_default()
        };
        Ok((columns, indexes))
    });
    handle.await.map_err(|error| format!("dbx-core task failed: {error}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, data_type: &str, pk: bool, nullable: bool, comment: Option<&str>) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: data_type.into(),
            is_primary_key: pk,
            is_nullable: nullable,
            comment: comment.map(Into::into),
            ..Default::default()
        }
    }

    fn index(name: &str, columns: &[&str], unique: bool, primary: bool) -> IndexInfo {
        serde_json::from_value(serde_json::json!({
            "name": name, "columns": columns, "is_unique": unique, "is_primary": primary,
            "filter": null, "index_type": null, "included_columns": null, "comment": null
        }))
        .expect("index")
    }

    fn request(table: &str) -> TableMetaRequest {
        TableMetaRequest {
            connection_id: "c1".into(),
            database: "app".into(),
            schema: "public".into(),
            table_name: table.into(),
            table_type: Some("TABLE".into()),
            db_type: serde_json::from_value(serde_json::json!("postgres")).ok(),
            driver_profile: None,
            catalog: None,
        }
    }

    fn users_fetch() -> FetchResult {
        Ok((vec![column("id", "integer", true, false, None)], Vec::new()))
    }

    #[test]
    fn header_meta_from_table_meta() {
        let mut email = column("email", "character varying", false, true, Some("mail address"));
        email.character_maximum_length = Some(255);
        let mut price = column("Price", "numeric", false, false, Some("  "));
        price.numeric_precision = Some(10);
        price.numeric_scale = Some(2);
        let meta = TableMeta {
            catalog: None,
            database: "app".into(),
            schema: Some("public".into()),
            table_name: "users".into(),
            table_type: "TABLE".into(),
            columns: vec![column("id", "integer", true, false, Some("key")), email, price],
            indexes: vec![index("ix_price", &["price"], false, false), index("ux_email", &["email"], true, false)],
            primary_keys: vec!["id".into()],
        };
        let result: Vec<String> = ["Price", "missing", "email", "id"].iter().map(|s| s.to_string()).collect();
        let header = meta.header_meta(&result);
        assert_eq!(header.comments, vec!["", "", "mail address", "key"]);
        assert_eq!(
            header.index_kinds,
            vec![Some(IndexKind::Index), None, Some(IndexKind::Unique), Some(IndexKind::Primary)]
        );
        assert_eq!(header.nullable, vec![None, None, None, None], "table-data context shows no nullability");
        assert_eq!(header.full_types, vec!["numeric(10,2)", "", "varchar(255)", "int"]);

        let results = meta.header_meta_for(&result, None, HeaderContext::Results);
        assert_eq!(results.nullable, vec![Some(false), None, Some(true), Some(false)]);
        let sources = vec![Some("email".to_string()), None, None, Some("id".to_string())];
        let aliased = meta.header_meta_for(
            &["mail".into(), "x".into(), "y".into(), "k".into()],
            Some(&sources),
            HeaderContext::Results,
        );
        assert_eq!(aliased.comments, vec!["mail address", "", "", "key"]);
        assert_eq!(aliased.nullable, vec![Some(true), None, None, Some(false)]);
    }

    #[test]
    fn save_meta_carries_the_target() {
        let meta = TableMeta {
            catalog: Some("cat".into()),
            database: "app".into(),
            schema: None,
            table_name: "t".into(),
            table_type: String::new(),
            columns: vec![column("id", "int", true, false, None)],
            indexes: vec![],
            primary_keys: vec!["id".into()],
        };
        let save = meta.to_save_meta();
        assert_eq!(save.catalog.as_deref(), Some("cat"));
        assert_eq!(save.database.as_deref(), Some("app"));
        assert_eq!(save.table_name, "t");
        assert_eq!(save.primary_keys, vec!["id"]);
        assert_eq!(save.columns.as_ref().map(Vec::len), Some(1));
        assert_eq!(meta.table_type(), None);
    }

    #[test]
    fn meta_cache_hits_within_30s_and_reloads_after() {
        let cache = TableMetaCache::new();
        let t0 = Instant::now();
        let req = request("users");
        let calls = Arc::new(Mutex::new(0));
        let fetch = |calls: Arc<Mutex<i32>>| {
            move || {
                *calls.lock().unwrap() += 1;
                async { users_fetch() }
            }
        };
        let (meta, status) =
            futures::executor::block_on(cache.load_with(req.clone(), t0, fetch(calls.clone()))).unwrap();
        assert_eq!(status, CacheStatus::Miss);
        assert_eq!(meta.primary_keys, vec!["id"]);
        assert_eq!(meta.schema.as_deref(), Some("public"));

        let at_29 = t0 + Duration::from_secs(29);
        assert!(cache.cached(&req, at_29).is_some());
        let (_, status) =
            futures::executor::block_on(cache.load_with(req.clone(), at_29, fetch(calls.clone()))).unwrap();
        assert_eq!(status, CacheStatus::Hit);
        assert_eq!(*calls.lock().unwrap(), 1);

        let at_31 = t0 + Duration::from_secs(31);
        assert!(cache.cached(&req, at_31).is_none());
        let (_, status) =
            futures::executor::block_on(cache.load_with(req.clone(), at_31, fetch(calls.clone()))).unwrap();
        assert_eq!(status, CacheStatus::Stale);
        assert_eq!(*calls.lock().unwrap(), 2);
        assert!(cache.cached(&req, at_31 + Duration::from_secs(1)).is_some());
    }

    #[test]
    fn meta_cache_dedupes_in_flight() {
        let cache = TableMetaCache::new();
        let now = Instant::now();
        let (tx, rx) = futures::channel::oneshot::channel::<FetchResult>();
        let calls = Arc::new(Mutex::new(0));
        let first = {
            let calls = calls.clone();
            cache.load_with(request("users"), now, move || {
                *calls.lock().unwrap() += 1;
                async move { rx.await.unwrap_or_else(|_| Err("dropped".into())) }
            })
        };
        let second = {
            let calls = calls.clone();
            cache.load_with(request("users"), now, move || {
                *calls.lock().unwrap() += 1;
                async { users_fetch() }
            })
        };
        tx.send(users_fetch()).unwrap();
        let (a, b) = futures::executor::block_on(futures::future::join(first, second));
        assert_eq!(*calls.lock().unwrap(), 1, "the second load joins the first");
        assert!(Arc::ptr_eq(&a.unwrap().0, &b.unwrap().0));
    }

    #[test]
    fn meta_cache_invalidated_by_disconnect() {
        let cache = TableMetaCache::new();
        let now = Instant::now();
        futures::executor::block_on(cache.load_with(request("users"), now, || async { users_fetch() })).unwrap();
        let mut other = request("users");
        other.connection_id = "c2".into();
        futures::executor::block_on(cache.load_with(other.clone(), now, || async { users_fetch() })).unwrap();

        // A load in flight across the disconnect finishes but never writes back.
        let (tx, rx) = futures::channel::oneshot::channel::<FetchResult>();
        let pending = cache.load_with(request("orders"), now, move || async move { rx.await.unwrap() });
        cache.invalidate_connection("c1");
        assert!(cache.cached(&request("users"), now).is_none());
        assert!(cache.cached(&other, now).is_some(), "other connections keep their entries");
        tx.send(users_fetch()).unwrap();
        futures::executor::block_on(pending).unwrap();
        assert!(cache.cached(&request("orders"), now).is_none(), "the stale load is dropped");

        // A load started after the invalidation does not join the orphaned one, and caches.
        let (_, status) =
            futures::executor::block_on(cache.load_with(request("orders"), now, || async { users_fetch() })).unwrap();
        assert_eq!(status, CacheStatus::Miss);
        assert!(cache.cached(&request("orders"), now).is_some());

        cache.invalidate_table(&request("orders"));
        assert!(cache.cached(&request("orders"), now).is_none());
    }

    /// Vue's matcher compares only connection, database, schema and table (P3.3 Task 6): a data tab
    /// opened on a `BASE TABLE` node (or with a driver profile / catalog) is invalidated by the
    /// structure editor's `TABLE` request, in flight too; other tables and schemas keep theirs.
    #[test]
    fn invalidate_table_ignores_table_type_profile_and_catalog() {
        let cache = TableMetaCache::new();
        let now = Instant::now();
        let mut base_table = request("users");
        base_table.table_type = Some("BASE TABLE".into());
        let mut untyped = request("users");
        untyped.table_type = None;
        untyped.driver_profile = Some("postgres".into());
        untyped.catalog = Some("cat".into());
        let mut other_schema = request("users");
        other_schema.schema = "audit".into();
        for req in [base_table.clone(), untyped.clone(), other_schema.clone(), request("orders")] {
            futures::executor::block_on(cache.load_with(req, now, || async { users_fetch() })).unwrap();
        }
        let (tx, rx) = futures::channel::oneshot::channel::<FetchResult>();
        let mut in_flight = request("users");
        in_flight.table_type = Some("VIEW".into());
        let pending = cache.load_with(in_flight.clone(), now, move || async move { rx.await.unwrap() });

        cache.invalidate_table(&request("users"));
        assert!(cache.cached(&base_table, now).is_none(), "BASE TABLE scope dropped");
        assert!(cache.cached(&untyped, now).is_none(), "untyped / profiled / catalog scope dropped");
        assert!(cache.cached(&other_schema, now).is_some(), "another schema keeps its entry");
        assert!(cache.cached(&request("orders"), now).is_some(), "another table keeps its entry");

        tx.send(users_fetch()).unwrap();
        futures::executor::block_on(pending).unwrap();
        assert!(cache.cached(&in_flight, now).is_none(), "the orphaned load never writes back");
    }

    /// R11 (`NT:385`): a structure save drops the table in every schema; other tables and databases stay.
    #[test]
    fn invalidate_table_name_ignores_schema() {
        let cache = TableMetaCache::new();
        let now = Instant::now();
        let mut audit = request("users");
        audit.schema = "audit".into();
        let mut other_database = request("users");
        other_database.database = "archive".into();
        for req in [request("users"), audit.clone(), request("orders"), other_database.clone()] {
            futures::executor::block_on(cache.load_with(req, now, || async { users_fetch() })).unwrap();
        }
        let first = request("users");
        cache.invalidate_table_name(&first.connection_id, &first.database, "users");
        assert!(cache.cached(&request("users"), now).is_none());
        assert!(cache.cached(&audit, now).is_none(), "every schema of the table");
        assert!(cache.cached(&request("orders"), now).is_some(), "another table keeps its entry");
        assert!(cache.cached(&other_database, now).is_some(), "another database keeps its entry");
    }

    /// P3.2 fix (g): `closeDatabaseConnection` drops one database's scopes; other databases keep theirs.
    #[test]
    fn invalidate_database_drops_only_that_database() {
        let cache = TableMetaCache::new();
        let now = Instant::now();
        let mut other_database = request("users");
        other_database.database = "archive".into();
        for req in [request("users"), request("orders"), other_database.clone()] {
            futures::executor::block_on(cache.load_with(req, now, || async { users_fetch() })).unwrap();
        }
        let first = request("users");
        cache.invalidate_database(&first.connection_id, &first.database);
        assert!(cache.cached(&request("users"), now).is_none());
        assert!(cache.cached(&request("orders"), now).is_none());
        assert!(cache.cached(&other_database, now).is_some(), "another database keeps its entry");
    }

    struct NoPrompt;

    impl crate::connections::connect_flow::PasswordPrompter for NoPrompt {
        fn request(
            &self,
            _: String,
            _: String,
        ) -> BoxFuture<'static, Option<crate::connections::connect_flow::PasswordAnswer>> {
            Box::pin(async { None })
        }
    }

    /// A temp SQLite table with a composite primary key and a unique index, and a keyless table
    /// whose row identity comes from its unique index.
    #[test]
    fn meta_loader_sqlite() {
        let dir = tempfile::tempdir().expect("temp dir");
        let services =
            crate::services::open(crate::app_paths::AppPaths::at(dir.path().join("data"))).expect("services");
        let database = dir.path().join("p26.db");
        rusqlite::Connection::open(&database)
            .unwrap()
            .execute_batch(
                "CREATE TABLE dbx_p26_meta (tenant INTEGER NOT NULL, id INTEGER NOT NULL, code TEXT, note TEXT, \
                 PRIMARY KEY (tenant, id)); CREATE UNIQUE INDEX ux_code ON dbx_p26_meta(code); \
                 CREATE TABLE dbx_p26_keyless (code TEXT, x INTEGER); CREATE UNIQUE INDEX ux_keyless ON dbx_p26_keyless(code);",
            )
            .unwrap();
        let config: dbx_core::models::connection::ConnectionConfig = serde_json::from_value(serde_json::json!({
            "id": "c1", "name": "P26", "db_type": "sqlite", "host": database.to_string_lossy(), "port": 0,
            "username": "", "password": "",
        }))
        .unwrap();
        let runtime = crate::services::runtime().expect("runtime");
        runtime.block_on(crate::sidebar::loader::connect(&services, config, &NoPrompt)).expect("connect");

        let cache = TableMetaCache::new();
        let req = |table: &str| TableMetaRequest {
            connection_id: "c1".into(),
            database: "main".into(),
            schema: "main".into(),
            table_name: table.into(),
            table_type: Some("TABLE".into()),
            db_type: Some(DatabaseType::Sqlite),
            driver_profile: None,
            catalog: None,
        };
        let (meta, status) = futures::executor::block_on(cache.load(&services, req("dbx_p26_meta"))).expect("load");
        assert_eq!(status, CacheStatus::Miss);
        assert_eq!(meta.primary_keys, vec!["tenant", "id"]);
        let names: Vec<&str> = meta.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["tenant", "id", "code", "note"]);
        assert!(meta.indexes.iter().any(|index| index.is_unique && index.columns == ["code"]), "{:?}", meta.indexes);
        let header = meta.header_meta(&["code".into(), "id".into()]);
        assert_eq!(header.index_kinds, vec![Some(IndexKind::Unique), Some(IndexKind::Primary)]);

        let (_, status) = futures::executor::block_on(cache.load(&services, req("dbx_p26_meta"))).expect("cached");
        assert_eq!(status, CacheStatus::Hit);

        let (keyless, _) = futures::executor::block_on(cache.load(&services, req("dbx_p26_keyless"))).expect("load");
        assert_eq!(keyless.primary_keys, vec!["code"], "the unique index identifies the row");
    }

    #[test]
    fn scope_key_matches_vue_shape() {
        let mut req = request("users");
        req.table_type = None;
        assert_eq!(
            req.scope_key(),
            r#"[["connectionId","c1"],["database","app"],["driverProfile","postgres"],["kind","table-metadata"],["schema","public"],["tableName","users"]]"#
        );
    }
}
