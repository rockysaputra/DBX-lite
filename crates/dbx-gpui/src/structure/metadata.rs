//! The structure metadata load service, refresh scopes and the in-memory facet cache
//! (`TableStructureEditor.vue:2069-2318`, `lib/table/tableStructureMetadataLoading.ts`,
//! `lib/metadata/objectMetadataCache.ts` without its disk tier, `metadataRuntimeCache.ts`).
//!
//! Everything here is backend-agnostic: the loads take a [`StructureMetadataBackend`] (the core
//! one is `structure::runtime::CoreStructureBackend`, tests use a fake). The futures are local
//! (`LocalBoxFuture`): await them from a GPUI foreground task. A backend's futures do no work
//! until they are polled.
//!
//! Staleness (Review Focus 3): every load returns its request id from a [`Sequencer`]; the caller
//! applies a result only while `seq.is_current(id)`. The [`FacetCache`] drops the write-back of a
//! load that an invalidation crossed, and [`revalidation_apply`] never replaces dirty drafts.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::schema::TablePartitionStatus;
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use futures::future::{FutureExt, LocalBoxFuture, Shared};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::connections::js::encode_uri_component;
use crate::objects::charset::{
    fallback_create_database_charset_metadata, parse_create_database_charset_metadata, CharsetMetadata,
};
use crate::sidebar::children::object_tree_query_schema;
use crate::table_data::meta::TableMetaRequest;

use super::capabilities::{structure_database_type, StructureCaps, TableInfoTab, TableMetadataCaps};
use super::data_types::merge_data_type_options;
use super::draft::RefreshScope;
use super::mysql::{
    mysql_table_collation_sql, mysql_table_engine_sql, parse_mysql_table_collation, parse_mysql_table_engine_metadata,
    MysqlTableEngineMetadata, MYSQL_STORAGE_ENGINES_SQL,
};

pub use super::runtime::{facet_cache, install_facet_cache};

/// `OBJECT_METADATA_CACHE_PREFIX` (`OMC:7`).
const OBJECT_METADATA_CACHE_PREFIX: &str = "object-meta:v1";

/// Vue `ObjectMetadataFacet` (`OMC:52`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MetadataFacet {
    Columns,
    Indexes,
    ForeignKeys,
    Constraints,
    Triggers,
    Comment,
    Owner,
}

impl MetadataFacet {
    /// The facet's key segment (the serde name).
    pub fn as_str(self) -> &'static str {
        match self {
            MetadataFacet::Columns => "columns",
            MetadataFacet::Indexes => "indexes",
            MetadataFacet::ForeignKeys => "foreign-keys",
            MetadataFacet::Constraints => "constraints",
            MetadataFacet::Triggers => "triggers",
            MetadataFacet::Comment => "comment",
            MetadataFacet::Owner => "owner",
        }
    }
}

/// Who and what the editor targets (TSE props + derived refs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructureTarget {
    pub connection_id: String,
    pub database: String,
    pub catalog: Option<String>,
    /// `props.schema` (execute_batch, owner/auto-increment schema).
    pub schema: Option<String>,
    /// `connectionObjectTreeQuerySchema` (`TSE:1117`): the schema every metadata call sends.
    pub metadata_schema: String,
    /// "" = create mode (`TSE:1119`).
    pub table_name: String,
    /// `tableStructureDatabaseTypeForConnection` (`TSE:873`).
    pub db_type: Option<DatabaseType>,
    pub connection_db_type: Option<DatabaseType>,
    pub driver_profile: Option<String>,
    pub product_version: Option<String>,
}

impl StructureTarget {
    pub fn from_config(
        config: &ConnectionConfig,
        database: &str,
        catalog: Option<&str>,
        schema: Option<&str>,
        table_name: &str,
    ) -> Self {
        Self {
            connection_id: config.id.clone(),
            database: database.to_string(),
            catalog: catalog.map(str::to_string),
            schema: schema.map(str::to_string),
            metadata_schema: object_tree_query_schema(config, database, schema),
            table_name: table_name.to_string(),
            db_type: structure_database_type(config),
            connection_db_type: Some(config.db_type),
            driver_profile: config.driver_profile.clone(),
            product_version: config.database_info.as_ref().and_then(|info| info.product_version.clone()),
        }
    }

    /// `isCreateMode` (`TSE:1119`): no table name.
    pub fn is_create_mode(&self) -> bool {
        self.table_name.is_empty()
    }

    /// `facetKey(ddlRequest(), facet)` (`OMC:58`, `TSE:333`): object type `TABLE`, every segment
    /// `encodeURIComponent`-ed, a trailing `:`.
    pub fn facet_key(&self, facet: MetadataFacet) -> String {
        let segments = [
            OBJECT_METADATA_CACHE_PREFIX.to_string(),
            encode_uri_component(&self.connection_id),
            encode_uri_component(&self.database),
            encode_uri_component(&self.metadata_schema),
            encode_uri_component(&self.table_name),
            encode_uri_component(self.catalog.as_deref().unwrap_or("")),
            encode_uri_component("TABLE"),
            facet.as_str().to_string(),
        ];
        format!("{}:", segments.join(":"))
    }

    /// `invalidationPrefix({ connectionId, database, schema: metadataSchema, tableName })`
    /// (`OMC:62`, `TSE:2290`): the prefix stops at the first empty segment.
    pub fn table_prefix(&self) -> String {
        invalidation_prefix(&self.connection_id, &self.database, &self.metadata_schema, &self.table_name)
    }

    /// The table-data metadata scope of this table (for `TableMetaCache::invalidate_table`), built
    /// as `table_data::surface` builds it for a table node (`tableType` `TABLE`).
    pub fn table_meta_request(&self) -> TableMetaRequest {
        let driver_profile = self
            .driver_profile
            .clone()
            .filter(|profile| !profile.is_empty())
            .or_else(|| self.connection_db_type.map(|db| db.as_str().to_string()));
        TableMetaRequest {
            connection_id: self.connection_id.clone(),
            database: self.database.clone(),
            schema: self.metadata_schema.clone(),
            table_name: self.table_name.clone(),
            table_type: Some("TABLE".to_string()),
            db_type: self.db_type,
            driver_profile,
            catalog: self.catalog.clone(),
        }
    }
}

/// `invalidationPrefix(match)` (`OMC:62-73`): `object-meta:v1:` plus the encoded connection,
/// database, schema and table, stopping at the first empty one.
pub fn invalidation_prefix(connection_id: &str, database: &str, schema: &str, table_name: &str) -> String {
    let mut parts = vec![OBJECT_METADATA_CACHE_PREFIX.to_string()];
    for segment in [connection_id, database, schema, table_name] {
        if segment.is_empty() {
            break;
        }
        parts.push(encode_uri_component(segment));
    }
    format!("{}:", parts.join(":"))
}

// ---------------------------------------------------------------------------------------------
// Refresh scopes (TSL)
// ---------------------------------------------------------------------------------------------

/// `visibleTableStructureRefreshScope` (`TSL:13-28`).
pub fn visible_refresh_scope(tab: TableInfoTab) -> RefreshScope {
    let mut scope = RefreshScope { table_comment: true, ..RefreshScope::default() };
    match tab {
        TableInfoTab::Columns => scope.columns = true,
        TableInfoTab::Indexes => {
            scope.columns = true;
            scope.indexes = true;
        }
        TableInfoTab::ForeignKeys => {
            scope.columns = true;
            scope.foreign_keys = true;
        }
        TableInfoTab::Constraints => scope.constraints = true,
        TableInfoTab::Triggers => scope.triggers = true,
        TableInfoTab::Ddl => {}
    }
    scope
}

/// `unloadedTableStructureRefreshScope` (`TSL:30-40`).
pub fn unloaded_refresh_scope(tab: TableInfoTab, loaded: &HashSet<MetadataFacet>) -> RefreshScope {
    let visible = visible_refresh_scope(tab);
    RefreshScope {
        columns: visible.columns && !loaded.contains(&MetadataFacet::Columns),
        indexes: visible.indexes && !loaded.contains(&MetadataFacet::Indexes),
        foreign_keys: visible.foreign_keys && !loaded.contains(&MetadataFacet::ForeignKeys),
        constraints: visible.constraints && !loaded.contains(&MetadataFacet::Constraints),
        triggers: visible.triggers && !loaded.contains(&MetadataFacet::Triggers),
        table_comment: visible.table_comment && !loaded.contains(&MetadataFacet::Comment),
    }
}

/// `hasTableStructureRefreshWork` (`TSL:42-44`).
pub fn has_refresh_work(scope: &RefreshScope) -> bool {
    scope.columns || scope.indexes || scope.foreign_keys || scope.constraints || scope.triggers || scope.table_comment
}

/// `withRequiredPostgresPrimaryKeyMetadata` (`TSE:1894-1898`): PostgreSQL edit mode reads the
/// primary key from the indexes, so a columns load (or the Columns tab before indexes loaded)
/// pulls them in.
pub fn with_required_postgres_primary_key_metadata(
    scope: RefreshScope,
    target: &StructureTarget,
    active: TableInfoTab,
    loaded: &HashSet<MetadataFacet>,
) -> RefreshScope {
    if target.is_create_mode() || target.db_type != Some(DatabaseType::Postgres) {
        return scope;
    }
    let needs = scope.columns || (active == TableInfoTab::Columns && !loaded.contains(&MetadataFacet::Indexes));
    if needs && !scope.indexes {
        RefreshScope { indexes: true, ..scope }
    } else {
        scope
    }
}

/// `postgresListRolesSql()` (`databaseUserAdmin.ts:306`), the generator's `sfc.postgresListRolesSql`.
pub const POSTGRES_LIST_ROLES_SQL: &str = r#"SELECT
  r.rolname AS "user",
  CASE WHEN r.rolcanlogin THEN 'LOGIN' ELSE 'ROLE' END AS "host",
  concat_ws(', ',
    CASE WHEN r.rolsuper THEN 'SUPERUSER' END,
    CASE WHEN r.rolcreatedb THEN 'CREATEDB' END,
    CASE WHEN r.rolcreaterole THEN 'CREATEROLE' END,
    CASE WHEN r.rolreplication THEN 'REPLICATION' END,
    CASE WHEN row_to_json(r)::text LIKE '%"rolbypassrls":true%' THEN 'BYPASSRLS' END
  ) AS "plugin"
FROM pg_catalog.pg_roles r
ORDER BY r.rolname;"#;

// ---------------------------------------------------------------------------------------------
// Backend
// ---------------------------------------------------------------------------------------------

/// The metadata calls of the structure editor (the Vue `api.*` calls it makes). Every schema call
/// uses `t.metadata_schema`. A returned future does no work until it is polled: a loader may
/// create a fallback's future and never poll it.
pub trait StructureMetadataBackend: 'static {
    /// `connectionStore.ensureConnected`.
    fn ensure_connected(&self, connection_id: &str) -> LocalBoxFuture<'static, Result<(), String>>;
    fn columns(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>>;
    fn indexes(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<IndexInfo>, String>>;
    fn foreign_keys(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ForeignKeyInfo>, String>>;
    fn constraints(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ConstraintInfo>, String>>;
    fn triggers(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TriggerInfo>, String>>;
    fn table_comment(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>>;
    /// The comment fallback (`TSE:1905`).
    fn list_tables(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>>;
    /// `api.listTables(connectionId, database, schema, filter, limit, offset, ["TABLE"], catalog)`
    /// (`TSE:2481`): one page of the Copy Fields source tables. The default filters the unpaged list
    /// (a name containing the filter, case-insensitive; plain tables only); the core backend asks the
    /// database for the page.
    fn list_source_tables(
        &self,
        t: &StructureTarget,
        filter: Option<String>,
        limit: usize,
        offset: usize,
    ) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        let all = self.list_tables(t);
        Box::pin(async move {
            let needle = filter.map(|filter| filter.to_lowercase());
            Ok(all
                .await?
                .into_iter()
                .filter(|table| table.table_type.eq_ignore_ascii_case("TABLE"))
                .filter(|table| needle.as_ref().is_none_or(|needle| table.name.to_lowercase().contains(needle)))
                .skip(offset)
                .take(limit)
                .collect())
        })
    }
    fn table_owner(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>>;
    fn partition_status(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<TablePartitionStatus, String>>;
    fn mysql_auto_increment(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>>;
    fn data_types(&self, connection_id: &str, database: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
    /// `api.executeQuery(connectionId, database, sql, undefined, undefined, { maxRows })`; `None`
    /// is Vue's call without options.
    fn query(
        &self,
        connection_id: &str,
        database: &str,
        sql: String,
        max_rows: Option<usize>,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>>;
}

// ---------------------------------------------------------------------------------------------
// Facet cache (R5)
// ---------------------------------------------------------------------------------------------

/// How a [`FacetCache::load`] was served (Vue's `cacheStatus` without `"disk"`, Q5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheStatus {
    Memory,
    Remote,
}

/// `METADATA_CACHE_DEFAULT_MEMORY_MB` (`MRC:3`).
const DEFAULT_BUDGET_MB: u32 = 64;
/// `METADATA_CACHE_CONNECTION_SHARE` (`MRC:9`).
const CONNECTION_SHARE: f64 = 0.25;

type FacetValue = Rc<dyn Any>;
type SharedFacetLoad = Shared<LocalBoxFuture<'static, Result<Option<FacetValue>, String>>>;

struct FacetEntry {
    value: FacetValue,
    connection_id: String,
    size_bytes: usize,
    /// `touchedAt`: a counter instead of `performance.now()` (same order, no ties).
    touched: u64,
}

/// Vue `InFlightLoad` (`OMC:17-21`).
struct FacetFlight {
    id: u64,
    force: bool,
    /// Set by an invalidation: the load still answers its callers but writes nothing back.
    invalidated: Rc<Cell<bool>>,
    future: SharedFacetLoad,
}

struct FacetInner {
    entries: HashMap<String, FacetEntry>,
    in_flight: HashMap<String, FacetFlight>,
    total_bytes: usize,
    budget_mb: u32,
    clock: u64,
    next_flight: u64,
}

impl Default for FacetInner {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            in_flight: HashMap::new(),
            total_bytes: 0,
            budget_mb: DEFAULT_BUDGET_MB,
            clock: 0,
            next_flight: 0,
        }
    }
}

impl FacetInner {
    fn budget_bytes(&self) -> usize {
        self.budget_mb as usize * 1024 * 1024
    }

    /// `connectionBudgetBytes` (`MRC:63`).
    fn connection_budget_bytes(&self) -> usize {
        (self.budget_bytes() as f64 * CONNECTION_SHARE).floor() as usize
    }

    fn connection_bytes(&self, connection_id: &str) -> usize {
        self.entries.values().filter(|entry| entry.connection_id == connection_id).map(|entry| entry.size_bytes).sum()
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn remove_entry(&mut self, key: &str) {
        if let Some(entry) = self.entries.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(entry.size_bytes);
        }
    }

    /// `evictOldest` (`MRC:138-145`).
    fn evict_oldest(&mut self, connection_id: Option<&str>) -> bool {
        let oldest = self
            .entries
            .iter()
            .filter(|(_, entry)| connection_id.is_none_or(|id| entry.connection_id == id))
            .min_by_key(|(_, entry)| entry.touched)
            .map(|(key, _)| key.clone());
        match oldest {
            Some(key) => {
                self.remove_entry(&key);
                true
            }
            None => false,
        }
    }

    /// `evictForInsert` (`MRC:147-157`).
    fn evict_for_insert(&mut self, connection_id: &str, size_bytes: usize) -> bool {
        while self.connection_bytes(connection_id) + size_bytes > self.connection_budget_bytes() {
            if !self.evict_oldest(Some(connection_id)) {
                return false;
            }
        }
        while self.total_bytes + size_bytes > self.budget_bytes() {
            if !self.evict_oldest(None) {
                return false;
            }
        }
        true
    }

    /// `getMetadataRuntimeCache` (`MRC:192-204`): a hit is touched again.
    fn hit(&mut self, key: &str) -> Option<FacetValue> {
        let touched = self.tick();
        let entry = self.entries.get_mut(key)?;
        entry.touched = touched;
        Some(entry.value.clone())
    }

    /// `setMetadataRuntimeCache` (`MRC:206-219`): a value whose estimate is over 1 MiB is skipped
    /// (an older entry under the key stays, as in Vue).
    fn store(&mut self, key: &str, value: FacetValue, size_bytes: usize, connection_id: &str) {
        if size_bytes > FacetCache::MAX_ENTRY_BYTES {
            return;
        }
        self.remove_entry(key);
        if !self.evict_for_insert(connection_id, size_bytes) {
            return;
        }
        let touched = self.tick();
        self.entries.insert(
            key.to_string(),
            FacetEntry { value, connection_id: connection_id.to_string(), size_bytes, touched },
        );
        self.total_bytes += size_bytes;
    }

    /// `invalidateInFlightLoad(cacheKey)` for one key (the forced path, `OMC:132`).
    fn invalidate_flights_exact(&mut self, key: &str) {
        if let Some(flight) = self.in_flight.remove(key) {
            flight.invalidated.set(true);
        }
    }

    /// `invalidateInFlightLoad` (`OMC:88-93`) for every key under `prefix`.
    fn invalidate_flights(&mut self, prefix: &str) {
        let keys: Vec<String> = self.in_flight.keys().filter(|key| key.starts_with(prefix)).cloned().collect();
        for key in keys {
            if let Some(flight) = self.in_flight.remove(&key) {
                flight.invalidated.set(true);
            }
        }
    }

    /// `invalidateMetadataRuntimeCachePrefix` (`MRC:221-227`).
    fn remove_prefix(&mut self, prefix: &str) {
        let keys: Vec<String> = self.entries.keys().filter(|key| key.starts_with(prefix)).cloned().collect();
        for key in keys {
            self.remove_entry(&key);
        }
    }
}

/// `estimateValueBytes` (`MRC:74-85`): `max(256, utf8(JSON) * 2 + 512)`.
fn estimate_value_bytes<T: Serialize>(value: &T) -> usize {
    let json = serde_json::to_string(value).unwrap_or_else(|_| "null".to_string());
    (json.len() * 2 + 512).max(256)
}

/// The metadata facet cache (R5): Vue's `loadObjectMetadataFacet` over the runtime cache, in memory
/// only (Q5). A GPUI global (`install_facet_cache`, `facet_cache`); cloning shares it. It holds
/// local futures, so it lives on the foreground thread.
#[derive(Clone, Default)]
pub struct FacetCache {
    inner: Rc<RefCell<FacetInner>>,
}

enum LoadPlan {
    Hit(FacetValue),
    Join(SharedFacetLoad),
    Start,
}

impl FacetCache {
    /// `METADATA_CACHE_MAX_ENTRY_BYTES` (`MRC:7`).
    pub const MAX_ENTRY_BYTES: usize = 1024 * 1024;

    /// `configureMetadataRuntimeCache` (`MRC:166-186`): normalized as `normalizeMetadataCacheMemoryMb`
    /// (over 512 → 64, under 16 → 16), then each connection and the total are evicted down to it.
    pub fn set_budget_mb(&self, mb: u32) {
        let mut inner = self.inner.borrow_mut();
        inner.budget_mb = if mb > 512 { DEFAULT_BUDGET_MB } else { mb.max(16) };
        let connections: HashSet<String> = inner.entries.values().map(|entry| entry.connection_id.clone()).collect();
        for connection_id in connections {
            while inner.connection_bytes(&connection_id) > inner.connection_budget_bytes() {
                if !inner.evict_oldest(Some(&connection_id)) {
                    break;
                }
            }
        }
        while inner.total_bytes > inner.budget_bytes() {
            if !inner.evict_oldest(None) {
                break;
            }
        }
    }

    /// The normalized budget [`set_budget_mb`](Self::set_budget_mb) applied (64 until then).
    pub fn budget_mb(&self) -> u32 {
        self.inner.borrow().budget_mb
    }

    /// `loadObjectMetadataFacet` (`OMC:127-189`) without the disk tier: a memory hit answers
    /// `(value, Memory)`; otherwise one shared load per key answers `(value, Remote)`. `force`
    /// joins a forced load in flight, else drops the entry and any non-forced load first.
    /// `Ok(None)` from the loader is returned but never cached (`OMC:171-174`). A load that an
    /// invalidation crossed still answers its callers but writes nothing back.
    pub async fn load<T: Serialize + DeserializeOwned + Clone + 'static>(
        &self,
        key: String,
        connection_id: &str,
        force: bool,
        loader: impl FnOnce() -> LocalBoxFuture<'static, Result<Option<T>, String>>,
    ) -> Result<(Option<T>, CacheStatus), String> {
        let plan = {
            let mut inner = self.inner.borrow_mut();
            if force {
                match inner.in_flight.get(&key) {
                    Some(flight) if flight.force => LoadPlan::Join(flight.future.clone()),
                    _ => {
                        inner.invalidate_flights_exact(&key);
                        inner.remove_prefix(&key);
                        LoadPlan::Start
                    }
                }
            } else if let Some(value) = inner.hit(&key) {
                LoadPlan::Hit(value)
            } else if let Some(flight) = inner.in_flight.get(&key) {
                LoadPlan::Join(flight.future.clone())
            } else {
                LoadPlan::Start
            }
        };
        match plan {
            LoadPlan::Hit(value) => Ok((Some(downcast::<T>(&value)?), CacheStatus::Memory)),
            LoadPlan::Join(future) => Ok((downcast_option::<T>(future.await?)?, CacheStatus::Remote)),
            LoadPlan::Start => {
                let future = self.start(key, connection_id, force, loader());
                Ok((downcast_option::<T>(future.await?)?, CacheStatus::Remote))
            }
        }
    }

    /// Registers a new in-flight load; its write-back lives inside the shared future, so whichever
    /// caller polls it caches the result.
    fn start<T: Serialize + Clone + 'static>(
        &self,
        key: String,
        connection_id: &str,
        force: bool,
        fetch: LocalBoxFuture<'static, Result<Option<T>, String>>,
    ) -> SharedFacetLoad {
        let invalidated = Rc::new(Cell::new(false));
        let id = {
            let mut inner = self.inner.borrow_mut();
            inner.next_flight += 1;
            inner.next_flight
        };
        let cache = Rc::downgrade(&self.inner);
        let (scope, owner, crossed) = (key.clone(), connection_id.to_string(), invalidated.clone());
        let body = async move {
            let result = fetch.await;
            let value =
                result.map(|value| value.map(|value| (estimate_value_bytes(&value), Rc::new(value) as FacetValue)));
            if let Some(cache) = cache.upgrade() {
                let mut inner = cache.borrow_mut();
                if let (Ok(Some((size, value))), false) = (&value, crossed.get()) {
                    inner.store(&scope, value.clone(), *size, &owner);
                }
                if inner.in_flight.get(&scope).is_some_and(|flight| flight.id == id) {
                    inner.in_flight.remove(&scope);
                }
            }
            value.map(|value| value.map(|(_, value)| value))
        };
        let shared = body.boxed_local().shared();
        self.inner.borrow_mut().in_flight.insert(key, FacetFlight { id, force, invalidated, future: shared.clone() });
        shared
    }

    /// `invalidateObjectMetadataCache` (`OMC:191-198`) without the Storage delete (Q5): drops the
    /// entries under `prefix` and orphans the loads in flight under it.
    pub fn invalidate_prefix(&self, prefix: &str) {
        let mut inner = self.inner.borrow_mut();
        inner.invalidate_flights(prefix);
        inner.remove_prefix(prefix);
    }

    /// `cancelObjectMetadataLoadsForConnection` (`OMC:201-206`): on disconnect.
    pub fn cancel_connection(&self, connection_id: &str) {
        self.invalidate_prefix(&format!("{OBJECT_METADATA_CACHE_PREFIX}:{}:", encode_uri_component(connection_id)));
    }
}

fn downcast<T: Clone + 'static>(value: &FacetValue) -> Result<T, String> {
    value.downcast_ref::<T>().cloned().ok_or_else(|| "metadata facet type mismatch".to_string())
}

fn downcast_option<T: Clone + 'static>(value: Option<FacetValue>) -> Result<Option<T>, String> {
    value.as_ref().map(downcast::<T>).transpose()
}

// ---------------------------------------------------------------------------------------------
// Request ids
// ---------------------------------------------------------------------------------------------

/// Request-id staleness (`structureLoadRequestId`, `sqlPreviewRequestId`, ...).
#[derive(Default)]
pub struct Sequencer {
    current: Cell<u64>,
}

impl Sequencer {
    /// `++requestId`: the new request is the current one.
    pub fn begin(&self) -> u64 {
        self.bump();
        self.current.get()
    }

    pub fn is_current(&self, id: u64) -> bool {
        self.current.get() == id
    }

    /// Supersedes every request begun so far.
    pub fn bump(&self) {
        self.current.set(self.current.get() + 1);
    }

    /// The latest id, without starting a request.
    pub fn current(&self) -> u64 {
        self.current.get()
    }
}

// ---------------------------------------------------------------------------------------------
// loadStructure
// ---------------------------------------------------------------------------------------------

/// The partition probe (`TSE:2097-2108`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartitionProbe {
    pub known: bool,
    pub is_partitioned_parent: bool,
}

/// The primary half of what `loadStructure` fetched: the columns, comment and partition probe Vue
/// awaits before it clears `loading` (`TSE:2144-2189`). The caller applies it only when
/// `seq.is_current(request_id)`, then awaits [`StructureLoad::secondary`].
#[derive(Debug)]
pub struct StructureLoad {
    pub request_id: u64,
    /// The effective scope (after the PostgreSQL primary-key rule).
    pub scope: RefreshScope,
    pub columns: Option<Vec<ColumnInfo>>,
    pub columns_from_cache: bool,
    /// `JSON.stringify(nextColumns)` (`TSE:2163`).
    pub columns_signature: Option<String>,
    pub comment: Option<String>,
    pub comment_from_cache: bool,
    pub partition: PartitionProbe,
    /// The primary facets this load filled (`loadedMetadataFacets.add`, `TSE:2164`, `:2174`).
    pub loaded_facets: Vec<MetadataFacet>,
    /// The secondary facets, still loading (`applySecondaryMetadata`, `TSE:2190-2245`). The caller
    /// awaits it after applying the primary part and applies it under the same id check;
    /// `blockSecondaryMetadata` (`TSE:2243`) is "await it before going on".
    pub secondary: SecondaryLoad,
}

/// `applySecondaryMetadata`'s inputs (`TSE:2191-2232`). A facet out of scope is `None`; a failure
/// stays per facet.
#[derive(Clone, Debug, Default)]
pub struct SecondaryMetadata {
    /// The id of the load this belongs to; applied only while `seq.is_current(request_id)` (`TSE:2192`).
    pub request_id: u64,
    pub indexes: Option<Result<Vec<IndexInfo>, String>>,
    pub foreign_keys: Option<Result<Vec<ForeignKeyInfo>, String>>,
    pub constraints: Option<Result<Vec<ConstraintInfo>, String>>,
    pub triggers: Option<Result<Vec<TriggerInfo>, String>>,
    /// A fulfilled facet counts as loaded, a capability-disabled `[]` included (`TSE:2215-2231`).
    pub loaded_facets: Vec<MetadataFacet>,
}

/// The secondary facets of a load, already running. Awaiting it never fails; cloning shares it.
#[derive(Clone)]
pub struct SecondaryLoad(Shared<LocalBoxFuture<'static, SecondaryMetadata>>);

impl SecondaryLoad {
    fn ready(metadata: SecondaryMetadata) -> Self {
        Self(futures::future::ready(metadata).boxed_local().shared())
    }
}

impl std::fmt::Debug for SecondaryLoad {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecondaryLoad")
    }
}

impl std::future::Future for SecondaryLoad {
    type Output = SecondaryMetadata;

    fn poll(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Self::Output> {
        self.0.poll_unpin(cx)
    }
}

/// A failed `load_structure`, with the id it ran under: a stale error is dropped like a stale
/// result, and only a current one clears the loading state (`TSE:2236-2244`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructureLoadError {
    pub request_id: u64,
    pub message: String,
}

/// `loadStructure` (`TSE:2069-2245`), the fetch half. The caller passes the effective scope
/// ([`with_required_postgres_primary_key_metadata`]); its columns rule is applied here again
/// (idempotent). Only facets in scope load; one the metadata capabilities disable resolves to
/// `Some(Ok(vec![]))` without a call (`TSE:2116-2135`). The partition probe runs for PostgreSQL
/// edit mode only, a failure reads as unknown (`TSE:2097-2108`). The comment goes through
/// [`load_table_comment`] when the capabilities allow it (`TSE:2136`). A columns or comment error
/// fails the load; the secondary facets fail one by one (`TSE:2191-2209`).
///
/// Every facet starts at once, as in Vue, but the answer returns as soon as the primary facets
/// settle: the secondary ones arrive through [`StructureLoad::secondary`] (`TSE:2236-2245`).
///
/// Without a connection, database or table (create mode) nothing loads and no request begins
/// (`TSE:2080`): the answer is empty, under the current id.
#[allow(clippy::too_many_arguments)]
pub async fn load_structure(
    backend: &dyn StructureMetadataBackend,
    cache: &FacetCache,
    seq: &Sequencer,
    target: &StructureTarget,
    caps: &StructureCaps,
    meta_caps: &TableMetadataCaps,
    scope: RefreshScope,
    force: bool,
) -> Result<StructureLoad, StructureLoadError> {
    let empty = |request_id: u64, scope: RefreshScope, secondary: SecondaryLoad| StructureLoad {
        request_id,
        scope,
        columns: None,
        columns_from_cache: false,
        columns_signature: None,
        comment: None,
        comment_from_cache: false,
        partition: PartitionProbe { known: true, is_partitioned_parent: false },
        loaded_facets: Vec::new(),
        secondary,
    };
    if target.connection_id.is_empty() || target.database.is_empty() || target.is_create_mode() {
        let request_id = seq.current();
        let secondary = SecondaryLoad::ready(SecondaryMetadata { request_id, ..SecondaryMetadata::default() });
        return Ok(empty(request_id, RefreshScope::default(), secondary));
    }
    let postgres = target.db_type == Some(DatabaseType::Postgres);
    let scope = if postgres && scope.columns { RefreshScope { indexes: true, ..scope } } else { scope };
    let request_id = seq.begin();
    let fail = move |message: String| StructureLoadError { request_id, message };
    backend.ensure_connected(&target.connection_id).await.map_err(fail)?;

    let connection_id = target.connection_id.as_str();
    let partition = async {
        if !postgres {
            return PartitionProbe { known: true, is_partitioned_parent: false };
        }
        match backend.partition_status(target).await {
            Ok(status) => PartitionProbe { known: true, is_partitioned_parent: status.is_partitioned_parent },
            Err(_) => PartitionProbe { known: false, is_partitioned_parent: false },
        }
    };
    let columns = async {
        if !scope.columns {
            return None;
        }
        Some(
            cache
                .load(target.facet_key(MetadataFacet::Columns), connection_id, force, || {
                    backend.columns(target).map(|result| result.map(Some)).boxed_local()
                })
                .await,
        )
    };
    let comment = async {
        if !(scope.table_comment && caps.caps.comment) {
            return None;
        }
        Some(load_table_comment(backend, cache, target, force).await)
    };
    // The backend futures do no work until polled, so creating them here is free (trait contract).
    let indexes = secondary_facet(
        scope.indexes,
        meta_caps.indexes,
        cache,
        target,
        MetadataFacet::Indexes,
        force,
        (scope.indexes && meta_caps.indexes).then(|| backend.indexes(target)),
    );
    let foreign_keys = secondary_facet(
        scope.foreign_keys,
        meta_caps.foreign_keys,
        cache,
        target,
        MetadataFacet::ForeignKeys,
        force,
        (scope.foreign_keys && meta_caps.foreign_keys).then(|| backend.foreign_keys(target)),
    );
    let constraints = secondary_facet(
        scope.constraints,
        meta_caps.constraints,
        cache,
        target,
        MetadataFacet::Constraints,
        force,
        (scope.constraints && meta_caps.constraints).then(|| backend.constraints(target)),
    );
    let triggers = secondary_facet(
        scope.triggers,
        meta_caps.triggers,
        cache,
        target,
        MetadataFacet::Triggers,
        force,
        (scope.triggers && meta_caps.triggers).then(|| backend.triggers(target)),
    );
    let secondary = SecondaryLoad(
        async move {
            let (indexes, foreign_keys, constraints, triggers) =
                futures::join!(indexes, foreign_keys, constraints, triggers);
            let mut loaded_facets = Vec::new();
            for (ok, facet) in [
                (matches!(indexes, Some(Ok(_))), MetadataFacet::Indexes),
                (matches!(foreign_keys, Some(Ok(_))), MetadataFacet::ForeignKeys),
                (matches!(constraints, Some(Ok(_))), MetadataFacet::Constraints),
                (matches!(triggers, Some(Ok(_))), MetadataFacet::Triggers),
            ] {
                if ok {
                    loaded_facets.push(facet);
                }
            }
            SecondaryMetadata { request_id, indexes, foreign_keys, constraints, triggers, loaded_facets }
        }
        .boxed_local()
        .shared(),
    );

    // The primary facets settle while the secondary ones keep running: a `select` drives both (the
    // secondary first, so every facet starts on the first poll, as Vue starts every promise), and
    // the shared secondary future keeps its progress for the caller.
    let primary = std::pin::pin!(async { futures::join!(partition, columns, comment) });
    let (partition, columns, comment) = match futures::future::select(secondary.clone(), primary).await {
        futures::future::Either::Left((_, primary)) => primary.await,
        futures::future::Either::Right((primary, _)) => primary,
    };

    let mut load = empty(request_id, scope, secondary);
    load.partition = partition;
    // Vue awaits the columns first (`TSE:2144`): their error wins.
    if let Some(result) = columns {
        let (value, status) = result.map_err(fail)?;
        let value = value.unwrap_or_default();
        load.columns_from_cache = status != CacheStatus::Remote;
        load.columns_signature = serde_json::to_string(&value).ok();
        load.columns = Some(value);
        load.loaded_facets.push(MetadataFacet::Columns);
    }
    if let Some(result) = comment {
        let (value, status) = result.map_err(fail)?;
        load.comment_from_cache = status != CacheStatus::Remote;
        if value.is_some() {
            load.loaded_facets.push(MetadataFacet::Comment);
        }
        load.comment = value;
    }
    Ok(load)
}

/// One secondary facet of `loadStructure` (`TSE:2116-2135`), owning what it needs so it can
/// outlive the call. `fetch` is `Some` exactly when the facet is in scope and supported.
fn secondary_facet<T: Serialize + DeserializeOwned + Clone + 'static>(
    in_scope: bool,
    supported: bool,
    cache: &FacetCache,
    target: &StructureTarget,
    facet: MetadataFacet,
    force: bool,
    fetch: Option<LocalBoxFuture<'static, Result<Vec<T>, String>>>,
) -> LocalBoxFuture<'static, Option<Result<Vec<T>, String>>> {
    let (cache, key, connection_id) = (cache.clone(), target.facet_key(facet), target.connection_id.clone());
    async move {
        if !in_scope {
            return None;
        }
        let Some(fetch) = fetch.filter(|_| supported) else {
            return Some(Ok(Vec::new()));
        };
        let result =
            cache.load(key, &connection_id, force, move || fetch.map(|result| result.map(Some)).boxed_local()).await;
        Some(result.map(|(value, _)| value.unwrap_or_default()))
    }
    .boxed_local()
}

/// `loadCachedTableComment` (`TSE:1914`) over `fetchTableCommentValue` (`TSE:1900-1912`): the
/// comment (`|| ""`), else the table's row of `list_tables` (case-insensitive name, not a `VIEW`),
/// else `None` (never cached). The caller has ensured the connection.
pub async fn load_table_comment(
    backend: &dyn StructureMetadataBackend,
    cache: &FacetCache,
    t: &StructureTarget,
    force: bool,
) -> Result<(Option<String>, CacheStatus), String> {
    cache
        .load(t.facet_key(MetadataFacet::Comment), &t.connection_id, force, || {
            let comment = backend.table_comment(t);
            let tables = backend.list_tables(t);
            let table_name = t.table_name.to_lowercase();
            async move {
                match comment.await {
                    Ok(comment) => Ok(Some(comment.unwrap_or_default())),
                    Err(_) => match tables.await {
                        Ok(tables) => Ok(Some(
                            tables
                                .into_iter()
                                .find(|table| table.name.to_lowercase() == table_name && table.table_type != "VIEW")
                                .and_then(|table| table.comment)
                                .unwrap_or_default(),
                        )),
                        Err(_) => Ok(None),
                    },
                }
            }
            .boxed_local()
        })
        .await
}

// ---------------------------------------------------------------------------------------------
// Revalidation (TSE:2247-2318)
// ---------------------------------------------------------------------------------------------

/// `TSE:2251-2254`: a load served columns or comment from memory, and was not forced, revalidates
/// them in the background. `Some((columns, comment))` names what to re-fetch.
pub fn revalidation_scope(load: &StructureLoad, force: bool) -> Option<(bool, bool)> {
    (!force && (load.columns_from_cache || load.comment_from_cache))
        .then_some((load.columns_from_cache, load.comment_from_cache))
}

/// `revalidateCachedStructureMetadata`'s fetch (`TSE:2283-2299`): drops the table's whole facet
/// prefix, then force-refetches the columns and comment named. A failure reads as `None`. The
/// caller checks its revalidation id and the load's request id before applying (`TSE:2297`).
pub async fn revalidate(
    backend: &dyn StructureMetadataBackend,
    cache: &FacetCache,
    target: &StructureTarget,
    columns: bool,
    comment: bool,
) -> (Option<Vec<ColumnInfo>>, Option<String>) {
    cache.invalidate_prefix(&target.table_prefix());
    let columns = async {
        if !columns {
            return None;
        }
        let result = cache
            .load(target.facet_key(MetadataFacet::Columns), &target.connection_id, true, || {
                backend.columns(target).map(|result| result.map(Some)).boxed_local()
            })
            .await;
        match result {
            Ok((value, _)) => value,
            Err(_) => {
                eprintln!("DBX_GPUI structure-editor columns-metadata-revalidation-failed");
                None
            }
        }
    };
    let comment = async {
        if !comment {
            return None;
        }
        match load_table_comment(backend, cache, target, true).await {
            Ok((value, _)) => value,
            Err(_) => {
                eprintln!("DBX_GPUI structure-editor comment-metadata-revalidation-failed");
                None
            }
        }
    };
    futures::join!(columns, comment)
}

/// What a revalidation may replace (`TSE:2301-2313`).
#[derive(Debug, PartialEq, Eq)]
pub struct RevalidationApply {
    pub columns: bool,
    pub comment: bool,
}

/// `TSE:2303` and `:2309`: fresh columns replace the drafts only while no column is edited and
/// their JSON differs from what the load applied; a fresh comment replaces it only while the
/// comment is clean and it differs from the original.
pub fn revalidation_apply(
    columns_dirty: bool,
    applied_signature: Option<&str>,
    fresh_columns: Option<&[ColumnInfo]>,
    comment_clean: bool,
    original_comment: &str,
    fresh_comment: Option<&str>,
) -> RevalidationApply {
    let columns = fresh_columns
        .is_some_and(|fresh| !columns_dirty && serde_json::to_string(fresh).ok().as_deref() != applied_signature);
    let comment = fresh_comment.is_some_and(|fresh| comment_clean && fresh != original_comment);
    RevalidationApply { columns, comment }
}

// ---------------------------------------------------------------------------------------------
// The other metadata loads
// ---------------------------------------------------------------------------------------------

/// `loadMysqlTableEngine`'s fetch (`TSE:1995-2001`): `SHOW ENGINES` and, in edit mode, the
/// table's engine; the draft refresh is the caller's. The caller checks `supportsMysqlEngine`.
pub async fn load_mysql_table_engine(
    backend: &dyn StructureMetadataBackend,
    t: &StructureTarget,
) -> Result<MysqlTableEngineMetadata, String> {
    backend.ensure_connected(&t.connection_id).await?;
    // TSE:1997-1998: `maxRows: 100` for the engines, `maxRows: 1` for the table's own row.
    let engines = backend.query(&t.connection_id, &t.database, MYSQL_STORAGE_ENGINES_SQL.to_string(), Some(100));
    let table = async {
        if t.is_create_mode() {
            return Ok(None);
        }
        backend
            .query(&t.connection_id, &t.database, mysql_table_engine_sql(&t.database, &t.table_name), Some(1))
            .await
            .map(Some)
    };
    let (engines, table) = futures::join!(engines, table);
    Ok(parse_mysql_table_engine_metadata(&engines?, table?.as_ref()))
}

/// `loadMysqlTableDefaultCollation` (`TSE:998-1013`): "" in create mode, without a target, and on
/// any failure. The caller checks `showCharacterSet`.
pub async fn load_mysql_table_default_collation(backend: &dyn StructureMetadataBackend, t: &StructureTarget) -> String {
    if t.is_create_mode() || t.connection_id.is_empty() || t.database.is_empty() {
        return String::new();
    }
    if backend.ensure_connected(&t.connection_id).await.is_err() {
        return String::new();
    }
    // TSE:1005: `maxRows: 1`.
    let sql = mysql_table_collation_sql(&t.database, &t.table_name);
    match backend.query(&t.connection_id, &t.database, sql, Some(1)).await {
        Ok(result) => parse_mysql_table_collation(Some(&result)),
        Err(_) => String::new(),
    }
}

/// `loadMysqlAutoIncrementCounter`'s fetch (`TSE:1964-1965`); the draft refresh is the caller's.
pub async fn load_mysql_auto_increment(
    backend: &dyn StructureMetadataBackend,
    t: &StructureTarget,
) -> Result<Option<String>, String> {
    backend.ensure_connected(&t.connection_id).await?;
    backend.mysql_auto_increment(t).await
}

/// `loadTableOwner`'s fetch (`TSE:2016-2033`) through the `owner` facet: `result.value || ""`.
/// The caller checks `supportsTableOwner` and a non-empty schema and table (`TSE:2022`).
pub async fn load_table_owner(
    backend: &dyn StructureMetadataBackend,
    cache: &FacetCache,
    t: &StructureTarget,
    force: bool,
) -> Result<String, String> {
    backend.ensure_connected(&t.connection_id).await?;
    let (value, _) = cache
        .load::<Option<String>>(t.facet_key(MetadataFacet::Owner), &t.connection_id, force, || {
            backend.table_owner(t).map(|result| result.map(Some)).boxed_local()
        })
        .await?;
    Ok(value.flatten().unwrap_or_default())
}

/// `loadTableOwnerRoles`'s fetch (`TSE:2042-2059`): the distinct non-empty `user` cells of
/// `postgresListRolesSql()` (`usersFromPostgresRolesResult`, `databaseUserAdmin.ts:283-295, 340`).
pub async fn load_table_owner_roles(
    backend: &dyn StructureMetadataBackend,
    t: &StructureTarget,
) -> Result<Vec<String>, String> {
    backend.ensure_connected(&t.connection_id).await?;
    // TSE:2051: `maxRows: 5000`.
    let result = backend.query(&t.connection_id, &t.database, POSTGRES_LIST_ROLES_SQL.to_string(), Some(5000)).await?;
    let index = |name: &str| result.columns.iter().position(|column| column.to_lowercase() == name);
    let (Some(user), Some(host)) = (index("user"), index("host")) else {
        return Ok(Vec::new());
    };
    let mut roles: Vec<String> = Vec::new();
    for row in &result.rows {
        let name = js_string(row.get(user));
        if name.is_empty() && js_string(row.get(host)).is_empty() {
            continue;
        }
        if !name.is_empty() && !roles.contains(&name) {
            roles.push(name);
        }
    }
    Ok(roles)
}

/// `String(value ?? "")` for a result cell.
fn js_string(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

/// `loadCharsetMetadata`'s fetch (`TSE:984-996`): `SHOW CHARACTER SET` and `SHOW COLLATION`
/// (no row cap, TSE:989); any failure gives the fallback. The caller checks `showCharacterSet`.
pub async fn load_charset_metadata(backend: &dyn StructureMetadataBackend, t: &StructureTarget) -> CharsetMetadata {
    if backend.ensure_connected(&t.connection_id).await.is_err() {
        return fallback_create_database_charset_metadata();
    }
    let charsets = backend.query(&t.connection_id, &t.database, "SHOW CHARACTER SET".to_string(), None);
    let collations = backend.query(&t.connection_id, &t.database, "SHOW COLLATION".to_string(), None);
    match futures::join!(charsets, collations) {
        (Ok(charsets), Ok(collations)) => parse_create_database_charset_metadata(&charsets, &collations),
        _ => fallback_create_database_charset_metadata(),
    }
}

/// `dynamicDataTypeOptionsCache` (`TSE:1599-1630`): module-level, keyed `conn\0db`, holding the
/// merge-normalized `list_data_types` answer; an empty answer is not cached. Cloning shares it.
#[derive(Clone, Default)]
pub struct DataTypeOptionsCache {
    inner: Arc<Mutex<HashMap<String, Vec<String>>>>,
}

impl DataTypeOptionsCache {
    /// `loadDynamicDataTypeOptions`'s fetch: `[]` without a connection or database and on any
    /// error. `is_current` is the caller's `requestId === dataTypeOptionsRequestId` check: a
    /// superseded answer is not cached (TSE:1617-1619), and the caller drops it too.
    pub async fn load(
        &self,
        backend: &dyn StructureMetadataBackend,
        connection_id: &str,
        database: &str,
        is_current: &dyn Fn() -> bool,
    ) -> Vec<String> {
        if connection_id.is_empty() || database.is_empty() {
            return Vec::new();
        }
        let key = format!("{connection_id}\u{0}{database}");
        if let Some(cached) = self.inner.lock().ok().and_then(|cache| cache.get(&key).cloned()) {
            return cached;
        }
        if backend.ensure_connected(connection_id).await.is_err() {
            return Vec::new();
        }
        let Ok(options) = backend.data_types(connection_id, database).await else {
            return Vec::new();
        };
        if !is_current() {
            return Vec::new();
        }
        let normalized = merge_data_type_options(&options, &[]);
        if !normalized.is_empty() {
            if let Ok(mut cache) = self.inner.lock() {
                cache.insert(key, normalized.clone());
            }
        }
        normalized
    }
}
