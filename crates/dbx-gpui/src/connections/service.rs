//! Save and Test from the connection dialog.
//!
//! Mirrors `ConnectionDialog.vue` `save` CD:5408-5456 with `persistGlobalTimeoutDrafts`
//! CD:5385-5402, and `stores/connectionStore.ts` `addConnection` :3236-3257, `updateConnection`
//! :3423-3451 and `applyGlobalTimeouts` :8340-8358.
//!
//! The submitted config carries the password the user typed even when "Save password" is off:
//! Test and the connect after Save need it. Only the copy handed to the repository is blanked,
//! so that password never reaches Storage or the Keychain; dbx-core keeps it in its in-memory
//! session credentials once a connect succeeds (`dbx_app::connect::record_session_credential`).

use dbx_core::models::connection::{ConnectionConfig, ConnectionTestResult};

use super::submit::SubmitConfig;
use super::timeout_inheritance::{self, global_timeouts, inherit_ids, CONNECT_IDS_KEY, QUERY_IDS_KEY};
use crate::services::Services;
use crate::settings::editor::EditorSettingsView;

/// New connections go to a sidebar group (the dialog's Group select; `None` = top level).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveMode {
    New { group_id: Option<String> },
    Edit,
}

/// Saves the dialog's submit in Vue's order and returns the saved copy (password blank when
/// "Save password" is off; use `submit.config` to connect).
///
/// 1. `persistGlobalTimeoutDrafts` CD:5385-5402: the global drafts go to `settings`, which are
///    saved at once; when a global value changed, every connection that inherits it takes it
///    (`applyGlobalTimeouts`).
/// 2. `addConnection` / `updateConnection`: `submit.for_persist()` (password blanked when
///    `save_password` is off). Editing a connection that no longer exists stops here (Vue
///    `updateConnection` returns when the id is gone). Then `persistTimeoutInheritance` (the
///    settings are saved when the ids changed), and only then the connection list
///    (`upsert_in_group` for a new connection, `upsert` for an edit) and the secret store
///    `flush`.
///
/// So a failing connection save leaves the settings already saved, as in Vue.
///
/// Run it on [`crate::services::runtime`]. `settings` is the caller's copy of the global
/// `EditorSettingsView`; it holds what was stored even when this fails. Only the
/// [`timeout_inheritance::CONNECTION_SETTINGS_KEYS`] this call changes are written, on top of
/// the settings stored at that moment, and the caller merges the same keys into the live global
/// with [`timeout_inheritance::merge_connection_keys`] (Vue's settings store keeps its in-memory
/// update on failure too).
pub async fn save_connection(
    services: &Services,
    submit: &SubmitConfig,
    mode: SaveMode,
    settings: &mut EditorSettingsView,
) -> Result<ConnectionConfig, String> {
    let repo = services.connections();
    let config = submit.for_persist();
    let base = settings.clone();

    let before = global_timeouts(settings);
    if timeout_inheritance::persist_global(submit.global, settings) {
        timeout_inheritance::save_connection_keys(&base, settings, &services.storage).await?;
    }
    let after = global_timeouts(settings);
    if after != before {
        let connect_ids = inherit_ids(settings, CONNECT_IDS_KEY);
        let query_ids = inherit_ids(settings, QUERY_IDS_KEY);
        repo.update_each(|connection| {
            let mut changed = false;
            if after.connect_secs != before.connect_secs
                && connect_ids.contains(&connection.id)
                && connection.connect_timeout_secs != after.connect_secs
            {
                connection.connect_timeout_secs = after.connect_secs;
                changed = true;
            }
            if after.query_secs != before.query_secs
                && query_ids.contains(&connection.id)
                && connection.query_timeout_secs != after.query_secs
            {
                connection.query_timeout_secs = after.query_secs;
                changed = true;
            }
            changed
        })
        .await?;
    }

    let previous = if mode == SaveMode::Edit { repo.get(&config.id).await? } else { None };
    if mode == SaveMode::Edit && previous.is_none() {
        return Ok(config);
    }
    if timeout_inheritance::persist_inheritance(&config.id, submit.inherit, settings) {
        timeout_inheritance::save_connection_keys(&base, settings, &services.storage).await?;
    }
    match mode {
        SaveMode::New { group_id } => repo.upsert_in_group(config.clone(), group_id.as_deref()).await?,
        SaveMode::Edit => {
            repo.upsert(config.clone()).await?;
            // `updateConnection`'s changed-config branch (connectionStore.ts:3423-3451) drops the
            // edited connection's stored tree: it may now show another server or schema list.
            if previous.is_some_and(|before| serde_json::to_value(&before).ok() != serde_json::to_value(&config).ok()) {
                crate::sidebar::cache::invalidate_connection(services, &config.id).await;
            }
        }
    }
    services.secrets().lock().map_err(|_| "Secret store lock poisoned".to_string())?.flush()?;
    Ok(config)
}

/// Deletes saved connections (their secrets and sidebar entries go with them) and drops their
/// ids from the timeout-inheritance lists: Vue `persistConnectionDeletion`
/// (`stores/connectionStore.ts:8288-8310`), connections first, then the settings when the ids
/// changed. Vue's rollback when the settings save fails is not ported: the stale ids left behind
/// name no connection and are pruned by the next delete.
///
/// Same threading and `settings` rules as [`save_connection`].
pub async fn delete_connections(
    services: &Services,
    ids: &[String],
    settings: &mut EditorSettingsView,
) -> Result<(), String> {
    let repo = services.connections();
    let base = settings.clone();
    repo.remove(ids).await?;
    for id in ids {
        crate::sidebar::cache::invalidate_connection(services, id).await;
    }
    // `removeSidebarTableNameFiltersForConnections` (`connectionStore.ts:1976-1991`, called by
    // `removeConnections`): their table-name filter scopes go too. The removal already succeeded,
    // so a failed write is only logged.
    {
        use crate::sidebar::table_name_filter::{TableNameFilters, STORAGE_KEY};
        let stored = services.storage.load_open_tabs_state_with_key(STORAGE_KEY).await.unwrap_or(None);
        let mut filters = TableNameFilters::from_value(stored.as_ref());
        if filters.remove_for_connections(ids) {
            if let Err(error) = services.storage.save_open_tabs_state_with_key(STORAGE_KEY, &filters.to_value()).await {
                eprintln!("DBX_GPUI table-name-filters-prune-failed {error}");
            }
        }
    }
    let kept = repo.saved_ids().await?;
    if timeout_inheritance::prune(&kept, settings) {
        timeout_inheritance::save_connection_keys(&base, settings, &services.storage).await?;
    }
    Ok(())
}

/// Test Connection (`test_connection_with_info`): `config` is the full submitted config,
/// typed password included. Nothing is saved.
pub async fn test_connection(services: &Services, config: ConnectionConfig) -> Result<ConnectionTestResult, String> {
    dbx_app::connect::test_connection(&services.state, config).await
}

/// Test SSH Tunnel (`test_connection_ssh_tunnel`), with the full submitted config.
pub async fn test_ssh_tunnel(services: &Services, config: ConnectionConfig) -> Result<String, String> {
    dbx_app::connect::test_ssh_tunnel(&services.state, config).await
}
