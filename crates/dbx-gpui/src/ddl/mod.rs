//! DDL cache, View DDL dialog, structure DDL tab and Export Structure (plan P3.5).

pub mod cache;
pub mod display;
pub mod export_structure;
pub mod structure_tab;
pub mod view_dialog;

use gpui_kit::{App, Task};

use crate::connections::js::encode_uri_component;
use crate::services::Services;
use crate::structure::metadata::facet_cache;
use crate::structure_editor::ddl_hook::{DdlTabHook, ViewDdlHook};
use crate::table_data::meta::TableMetaCache;
use crate::workspace::Workspace;

use cache::{CoreDdlStore, DdlCache, MetadataMatch, OBJECT_META_CACHE_PREFIX};

/// Installs the [`DdlCache`] global once (idempotent). Its budget is the desktop setting
/// `metadata_cache_max_memory_mb`, read on the runtime and applied when it arrives (Vue
/// `configureMetadataRuntimeCache`); until then the 64 MB default holds. It also installs the P3.4
/// hooks: the View DDL handler (Task 2) and the structure editor's DDL tab factory (Task 3).
pub fn install(services: &Services, cx: &mut App) {
    cx.set_global(ViewDdlHook(Some(Workspace::open_view_ddl)));
    cx.set_global(DdlTabHook(Some(structure_tab::ddl_tab_factory)));
    if cx.try_global::<DdlCache>().is_some() {
        return;
    }
    let cache = DdlCache::new(std::rc::Rc::new(CoreDdlStore::new(services.clone())), cx.foreground_executor().clone());
    cx.set_global(cache.clone());
    let Ok(runtime) = crate::services::runtime() else { return };
    let storage = services.storage.clone();
    let job = runtime.spawn(async move { storage.load_desktop_settings().await });
    cx.spawn(async move |_| {
        if let Ok(Ok(settings)) = job.await {
            cache.set_budget_mb(u32::try_from(settings.metadata_cache_max_memory_mb).unwrap_or(u32::MAX));
        }
    })
    .detach();
}

/// `configureMetadataRuntimeCache` on a desktop-settings save: re-applies the DDL cache's budget.
pub fn apply_ddl_cache_budget(metadata_cache_max_memory_mb: usize, cx: &App) {
    if let Some(cache) = cx.try_global::<DdlCache>() {
        cache.set_budget_mb(u32::try_from(metadata_cache_max_memory_mb).unwrap_or(u32::MAX));
    }
}

/// R4, the single metadata invalidation entry (`invalidateMetadataCache` +
/// `invalidateObjectDdlCache`, `CS:2079-2117`, `ODC:206-214`):
/// - the shared `TableMetaCache`: the table's scopes when the match names a table, else the
///   database's, else the connection's (a schema-level match drops its whole database: a few extra
///   reloads, no finer key);
/// - the facet cache under the match's `object-meta:v1:` prefix;
/// - the DDL cache (memory, loads, reads now; the snapshot delete through the returned task).
///
/// The task resolves when the persisted snapshot delete finished; callers usually detach it.
pub fn invalidate_object_metadata(m: MetadataMatch, cx: &mut App) -> Task<()> {
    if let (Some(connection_id), Some(table_cache)) =
        (m.connection_id.as_deref().filter(|id| !id.is_empty()), cx.try_global::<TableMetaCache>())
    {
        match (m.database.as_deref().filter(|d| !d.is_empty()), m.table_name.as_deref().filter(|t| !t.is_empty())) {
            (Some(database), Some(table)) => table_cache.invalidate_table_name(connection_id, database, table),
            (Some(database), None) => table_cache.invalidate_database(connection_id, database),
            _ => table_cache.invalidate_connection(connection_id),
        }
    }
    facet_cache(cx).invalidate_prefix(&m.prefix(OBJECT_META_CACHE_PREFIX));
    let deletion = cx.try_global::<DdlCache>().map(|cache| cache.invalidate(&m));
    cx.spawn(async move |_| {
        if let Some(deletion) = deletion {
            deletion.await;
        }
    })
}

/// `cancelObjectDdlLoadsForConnection` + `cancelObjectMetadataLoadsForConnection` (`CS:3988` in
/// `cancelConnecting`, `:4015` in `disconnect`): stops the connection's loads without deleting the
/// persisted snapshot.
pub fn cancel_object_metadata_for_connection(connection_id: &str, cx: &mut App) {
    if let Some(cache) = cx.try_global::<DdlCache>() {
        cache.cancel_connection(connection_id);
    }
    facet_cache(cx).cancel_connection(connection_id);
}

/// `cancelObjectDdlLoadsForDatabase` + `cancelObjectMetadataLoadsForDatabase` (`CS:4070`).
pub fn cancel_object_metadata_for_database(connection_id: &str, database: &str, cx: &mut App) {
    if let Some(cache) = cx.try_global::<DdlCache>() {
        cache.cancel_database(connection_id, database);
    }
    let prefix = format!(
        "{OBJECT_META_CACHE_PREFIX}:{}:{}:",
        encode_uri_component(connection_id),
        encode_uri_component(database)
    );
    facet_cache(cx).invalidate_prefix(&prefix);
}
