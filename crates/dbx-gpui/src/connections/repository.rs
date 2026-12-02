//! `ConnectionRepository`: saved connections and the sidebar layout over dbx-core
//! `Storage`, with every secret split out to a `SecretStore` (the Keychain in
//! the app). Storage only ever receives blanked configs, so its
//! `connection_secrets` table stays empty; `state.configs` (the runtime cache
//! used for pool rebuilds and reconnects) receives the hydrated configs.
//!
//! Mirrors the Vue store (`apps/desktop/src/stores/connectionStore.ts`):
//! `persistConnections` saves the whole list without one-time connections,
//! `addConnection` blanks the password when `save_password` is false,
//! `removeConnections` also drops the ids from the sidebar layout, and
//! `pasteConnectionClipboard` + `appendConnectionToLayout`
//! (`apps/desktop/src/lib/sidebar/sidebarLayout.ts`) duplicate a connection.
//! Connection order and groups live only in the sidebar layout.

use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use dbx_app::connections::{
    drop_mq_adapters_for_connection_ids, drop_nacos_adapters_for_connection_ids, sync_connection_configs,
};
use dbx_core::connection::AppState;
use dbx_core::db;
use dbx_core::models::connection::{ConnectionConfig, DatabaseConnectionInfo, DatabaseType, TransportLayerConfig};
use serde_json::Value;

use crate::secrets::{
    connection_accounts, hydrate_connection, hydrate_tunnel_profile, split_connection, split_tunnel_profile,
    tunnel_profile_accounts, SecretStore, SplitSecrets,
};
use crate::sidebar::layout::SidebarLayout;

/// What [`ConnectionRepository::import_connections`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportedConnections {
    /// Each imported id to the id it has in the saved list: its new id, or the id of the saved
    /// connection it duplicates (same name, host and port).
    pub id_map: std::collections::HashMap<String, String>,
    /// `(imported id, new id)` of the connections added, in import order.
    pub added: Vec<(String, String)>,
}

pub struct ConnectionRepository {
    state: Arc<AppState>,
    secrets: Arc<Mutex<dyn SecretStore>>,
    /// Serializes every public operation: each mutation is load → modify →
    /// save, so two interleaved ones would drop each other's connections.
    op_lock: tokio::sync::Mutex<()>,
}

impl ConnectionRepository {
    pub fn new(state: Arc<AppState>, secrets: Arc<Mutex<dyn SecretStore>>) -> Self {
        Self { state, secrets, op_lock: tokio::sync::Mutex::new(()) }
    }

    /// Saved connections with their secrets, canonicalized. Also hydrates the
    /// shared tunnel profiles into the `AppState` override (connect reads
    /// profiles from there instead of the blanked Storage copies) and syncs the
    /// hydrated configs into `state.configs`.
    pub async fn load_all(&self) -> Result<Vec<ConnectionConfig>, String> {
        let _op = self.op_lock.lock().await;
        let configs = self.load_hydrated().await?;
        let mut profiles = self.state.storage.load_tunnel_profiles().await?;
        {
            let store = self.store()?;
            for profile in &mut profiles {
                let missing = hydrate_tunnel_profile(profile, &*store)?;
                warn_missing("tunnel profile", profile.id(), missing);
            }
        }
        self.state.set_tunnel_profiles_override(Some(profiles)).await;
        self.sync_runtime(&configs).await;
        Ok(configs)
    }

    /// Replaces the saved list (one-time connections are not saved): secrets to
    /// the store, blanked configs to Storage, hydrated configs to `state.configs`.
    pub async fn save_all(&self, configs: &[ConnectionConfig]) -> Result<(), String> {
        let _op = self.op_lock.lock().await;
        let previous = self.load_hydrated().await?;
        self.save_replacing(configs, &previous).await
    }

    /// Replaces the connection with the same id, or appends it.
    pub async fn upsert(&self, config: ConnectionConfig) -> Result<(), String> {
        let _op = self.op_lock.lock().await;
        let previous = self.load_hydrated().await?;
        let mut configs = previous.clone();
        match configs.iter_mut().find(|existing| existing.id == config.id) {
            Some(existing) => *existing = config,
            None => configs.push(config),
        }
        self.save_replacing(&configs, &previous).await
    }

    /// Deletes the connections, their secrets and their sidebar layout entries.
    pub async fn remove(&self, ids: &[String]) -> Result<(), String> {
        let _op = self.op_lock.lock().await;
        let previous = self.load_hydrated().await?;
        let removed: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let remaining: Vec<ConnectionConfig> =
            previous.iter().filter(|config| !removed.contains(config.id.as_str())).cloned().collect();
        self.save_replacing(&remaining, &previous).await?;
        if let Some(layout) = self.state.storage.load_sidebar_layout().await? {
            if layout.get("order").is_some_and(Value::is_array) {
                // `removeConnectionFromSidebarLayout` per removed id (connectionStore.ts:3376).
                let mut typed = SidebarLayout::from_value(Some(&layout));
                for id in &removed {
                    typed.remove_connection(id);
                }
                self.state.storage.save_sidebar_layout(&typed.to_value()).await?;
            }
        }
        Ok(())
    }

    /// Copies a connection under a new id and `"<name> (Copy)"`, secrets
    /// included, and appends it to the source's sidebar group (Vue
    /// `pasteConnectionClipboard`). Returns the saved copy.
    pub async fn duplicate(&self, id: &str) -> Result<ConnectionConfig, String> {
        let _op = self.op_lock.lock().await;
        let previous = self.load_hydrated().await?;
        let source =
            previous.iter().find(|config| config.id == id).ok_or_else(|| format!("Connection not found: {id}"))?;
        let mut copy = source.clone();
        copy.id = uuid::Uuid::new_v4().to_string();
        copy.name = format!("{} (Copy)", source.name);
        let mut configs = previous.clone();
        configs.push(copy.clone());
        self.save_replacing(&configs, &previous).await?;
        if let Some(layout) = self.state.storage.load_sidebar_layout().await? {
            self.state.storage.save_sidebar_layout(&append_copy_to_layout(layout, id, &copy.id)).await?;
        }
        Ok(normalized(&copy))
    }

    /// Vue `addConnection` / `updateConnection`'s list step: an existing id is
    /// replaced in place and the layout is left untouched; a new id is appended
    /// and placed at the end of `group_id` (`appendConnectionToLayout`), or of
    /// the top level when the group is `None` or unknown. Without a stored
    /// layout the new connection simply follows the others in sidebar order.
    pub async fn upsert_in_group(&self, config: ConnectionConfig, group_id: Option<&str>) -> Result<(), String> {
        let _op = self.op_lock.lock().await;
        let previous = self.load_hydrated().await?;
        let mut configs = previous.clone();
        let id = config.id.clone();
        let is_new = match configs.iter_mut().find(|existing| existing.id == config.id) {
            Some(existing) => {
                *existing = config;
                false
            }
            None => {
                configs.push(config);
                true
            }
        };
        self.save_replacing(&configs, &previous).await?;
        if is_new {
            if let Some(layout) = self.state.storage.load_sidebar_layout().await? {
                self.state.storage.save_sidebar_layout(&append_connection_to_layout(layout, &id, group_id)).await?;
            }
        }
        Ok(())
    }

    /// Vue `applyConnectionsImport`'s list step (connectionStore.ts:8820-8849): every incoming
    /// `(imported id, config)` that does not duplicate a saved or earlier incoming connection
    /// (same name, host and port) is saved under a new id, appended to the top level of the stored
    /// sidebar layout (`addConnection` with no target group). One load, one save: the secrets go to the
    /// store once for the whole batch. A duplicate is skipped and maps to the connection it equals.
    pub async fn import_connections(
        &self,
        incoming: Vec<(String, ConnectionConfig)>,
    ) -> Result<ImportedConnections, String> {
        let _op = self.op_lock.lock().await;
        let previous = self.load_hydrated().await?;
        let mut configs = previous.clone();
        let mut outcome = ImportedConnections::default();
        for (imported_id, mut config) in incoming {
            let duplicate = configs
                .iter()
                .find(|saved| saved.name == config.name && saved.host == config.host && saved.port == config.port);
            if let Some(duplicate) = duplicate {
                outcome.id_map.insert(imported_id, duplicate.id.clone());
                continue;
            }
            config.id = uuid::Uuid::new_v4().to_string();
            outcome.id_map.insert(imported_id.clone(), config.id.clone());
            outcome.added.push((imported_id, config.id.clone()));
            configs.push(config);
        }
        if outcome.added.is_empty() {
            return Ok(outcome);
        }
        self.save_replacing(&configs, &previous).await?;
        if let Some(layout) = self.state.storage.load_sidebar_layout().await? {
            if layout.is_object() {
                let mut typed = SidebarLayout::from_value(Some(&layout));
                for (_, id) in &outcome.added {
                    typed.append_connection(id, None);
                }
                self.state.storage.save_sidebar_layout(&typed.to_value()).await?;
            }
        }
        Ok(outcome)
    }

    /// Vue `tunnelProfileStore.saveProfiles(merged)` after an import (connectionStore.ts:8837-8848):
    /// each incoming profile replaces the one with its id or is appended. Secrets go to the store,
    /// blanked copies to Storage, and the hydrated list becomes the `AppState` override.
    pub async fn merge_tunnel_profiles(&self, incoming: Vec<TransportLayerConfig>) -> Result<(), String> {
        let _op = self.op_lock.lock().await;
        let previous = self.current_tunnel_profiles().await?;
        let mut merged = previous.clone();
        for profile in incoming {
            if profile.id().is_empty() {
                continue;
            }
            match merged.iter().position(|existing| existing.id() == profile.id()) {
                Some(index) => merged[index] = profile,
                None => merged.push(profile),
            }
        }
        self.store_tunnel_profiles(merged, &previous).await
    }

    /// `tunnelProfileStore.init()` / `refresh()` (`stores/tunnelProfileStore.ts`): the shared tunnel
    /// profiles with their secrets. The `AppState` override `load_all` installs when there is one, else
    /// Storage's blanked copies hydrated from the store (which then become the override), so Settings
    /// never edits a list that is missing the saved profiles.
    pub async fn load_tunnel_profiles(&self) -> Result<Vec<TransportLayerConfig>, String> {
        let _op = self.op_lock.lock().await;
        self.current_tunnel_profiles().await
    }

    /// Vue `tunnelProfileStore.saveProfiles(next)` (Settings > Tunnels Save): replaces the whole list.
    /// Secrets go to the store (flushed), blanked copies to Storage, then the accounts of every
    /// deleted profile and of every secret field the user cleared are deleted, and the hydrated list
    /// becomes the `AppState` override connect reads. Nothing secret reaches Storage, a log or an
    /// error. A failed Storage write leaves the old items in place.
    pub async fn save_tunnel_profiles(&self, profiles: Vec<TransportLayerConfig>) -> Result<(), String> {
        let _op = self.op_lock.lock().await;
        let previous = self.current_tunnel_profiles().await?;
        self.store_tunnel_profiles(profiles, &previous).await
    }

    /// The override, or Storage's profiles hydrated from the store (installed as the override).
    async fn current_tunnel_profiles(&self) -> Result<Vec<TransportLayerConfig>, String> {
        if let Some(profiles) = self.state.tunnel_profiles_override().await {
            return Ok(profiles);
        }
        let mut profiles = self.state.storage.load_tunnel_profiles().await?;
        {
            let store = self.store()?;
            for profile in &mut profiles {
                let missing = hydrate_tunnel_profile(profile, &*store)?;
                warn_missing("tunnel profile", profile.id(), missing);
            }
        }
        self.state.set_tunnel_profiles_override(Some(profiles.clone())).await;
        Ok(profiles)
    }

    /// Secrets, then Storage, then the stale deletes, then the override (see [`Self::save_tunnel_profiles`]).
    async fn store_tunnel_profiles(
        &self,
        profiles: Vec<TransportLayerConfig>,
        previous: &[TransportLayerConfig],
    ) -> Result<(), String> {
        let splits: Vec<(TransportLayerConfig, Vec<(String, String)>)> =
            profiles.iter().map(split_tunnel_profile).collect();
        let kept: HashSet<&str> =
            splits.iter().flat_map(|(_, secrets)| secrets.iter().map(|(account, _)| account.as_str())).collect();
        let stale: BTreeSet<String> = previous
            .iter()
            .chain(&profiles)
            .flat_map(tunnel_profile_accounts)
            .filter(|account| !kept.contains(account.as_str()))
            .collect();
        {
            let mut store = self.store()?;
            for (account, secret) in splits.iter().flat_map(|(_, secrets)| secrets) {
                store.store(account, secret)?;
            }
            store.flush()?;
        }
        let blanked: Vec<TransportLayerConfig> = splits.into_iter().map(|(blanked, _)| blanked).collect();
        self.state.storage.save_tunnel_profiles(&blanked).await?;
        {
            let mut store = self.store()?;
            for account in &stale {
                store.delete(account)?;
            }
            store.flush()?;
        }
        self.state.set_tunnel_profiles_override(Some(profiles)).await;
        Ok(())
    }

    /// The saved connection with its secrets, or `None`. No side effects (no
    /// runtime sync, no tunnel-profile override).
    /// Only that connection's secrets are read from the store.
    pub async fn get(&self, id: &str) -> Result<Option<ConnectionConfig>, String> {
        let _op = self.op_lock.lock().await;
        let saved = self.state.storage.load_connections().await?.into_iter().find(|config| config.id == id);
        let Some(mut config) = saved else { return Ok(None) };
        let store = self.store()?;
        let missing = hydrate_connection(&mut config, &*store)?;
        warn_missing("connection", &config.id, missing);
        Ok(Some(config.canonicalized()))
    }

    /// The saved connection ids, in saved order (no secrets read).
    pub async fn saved_ids(&self) -> Result<Vec<String>, String> {
        let _op = self.op_lock.lock().await;
        Ok(self.state.storage.load_connections().await?.into_iter().map(|config| config.id).collect())
    }

    /// Rewrites every saved connection `edit` changes (returns `true` for),
    /// under one lock. Returns whether anything was saved.
    pub async fn update_each(
        &self,
        mut edit: impl FnMut(&mut ConnectionConfig) -> bool + Send,
    ) -> Result<bool, String> {
        let _op = self.op_lock.lock().await;
        let previous = self.load_hydrated().await?;
        let mut configs = previous.clone();
        let mut changed = false;
        for config in &mut configs {
            changed |= edit(config);
        }
        if changed {
            self.save_replacing(&configs, &previous).await?;
        }
        Ok(changed)
    }

    /// The shared tunnel profiles with their secrets: the `AppState` override
    /// `load_all` installs (Storage holds only blanked copies). Empty before the
    /// first `load_all`.
    pub async fn tunnel_profiles(&self) -> Result<Vec<TransportLayerConfig>, String> {
        let _op = self.op_lock.lock().await;
        Ok(self.state.tunnel_profiles_override().await.unwrap_or_default())
    }

    /// Vue `updateConnectionDatabaseInfo` → `save_connection_database_info`: an
    /// in-place `config_json` update that never touches secrets.
    pub async fn save_database_info(&self, id: &str, info: Option<DatabaseConnectionInfo>) -> Result<(), String> {
        let _op = self.op_lock.lock().await;
        self.state.save_connection_database_info(id, info).await
    }

    pub async fn load_layout(&self) -> Result<Option<Value>, String> {
        let _op = self.op_lock.lock().await;
        self.state.storage.load_sidebar_layout().await
    }

    /// Serialized with `remove`/`duplicate`, which rewrite the stored layout.
    pub async fn save_layout(&self, layout: &Value) -> Result<(), String> {
        let _op = self.op_lock.lock().await;
        self.state.storage.save_sidebar_layout(layout).await
    }

    fn store(&self) -> Result<MutexGuard<'_, dyn SecretStore + 'static>, String> {
        self.secrets.lock().map_err(|_| "Secret store lock poisoned".to_string())
    }

    /// Storage configs (blank secrets) filled from the store, then canonicalized
    /// like dbx-app `load_connection_configs`. A missing item leaves its field
    /// blank and is logged by account name.
    async fn load_hydrated(&self) -> Result<Vec<ConnectionConfig>, String> {
        let mut configs = self.state.storage.load_connections().await?;
        let store = self.store()?;
        for config in &mut configs {
            let missing = hydrate_connection(config, &*store)?;
            warn_missing("connection", &config.id, missing);
            *config = config.canonicalized();
        }
        Ok(configs)
    }

    /// `previous` is the hydrated saved list; its accounts that the new split no
    /// longer emits are deleted. Order: validate, new secrets (flushed),
    /// Storage, stale deletes (flushed), runtime cache — a failed Storage write
    /// leaves the old configs' secrets in place.
    async fn save_replacing(&self, configs: &[ConnectionConfig], previous: &[ConnectionConfig]) -> Result<(), String> {
        let configs: Vec<ConnectionConfig> = configs.iter().filter(|config| !config.one_time).map(normalized).collect();
        validate(&configs)?;
        let splits: Vec<SplitSecrets> = configs.iter().map(split_connection).collect();
        let kept: HashSet<&str> =
            splits.iter().flat_map(|split| split.secrets.iter().map(|(account, _)| account.as_str())).collect();
        let stale: BTreeSet<String> = previous
            .iter()
            .chain(&configs)
            .flat_map(connection_accounts)
            .filter(|account| !kept.contains(account.as_str()))
            .collect();
        {
            let mut store = self.store()?;
            for (account, secret) in splits.iter().flat_map(|split| &split.secrets) {
                store.store(account, secret)?;
            }
            store.flush()?;
        }
        let blanked: Vec<ConnectionConfig> = splits.into_iter().map(|split| split.blanked).collect();
        self.state.storage.save_connections(&blanked).await?;
        {
            let mut store = self.store()?;
            for account in &stale {
                store.delete(account)?;
            }
            store.flush()?;
        }
        self.sync_runtime(&configs).await;
        Ok(())
    }

    /// dbx-app `load/save_connection_configs` after their Storage step, with the
    /// hydrated configs so reconnects and pool rebuilds keep their secrets.
    async fn sync_runtime(&self, configs: &[ConnectionConfig]) {
        let state = &*self.state;
        let sync = sync_connection_configs(state, configs).await;
        for id in &sync.connection_pool_ids_to_drop {
            state.remove_connection_pools_detached(id).await;
        }
        drop_nacos_adapters_for_connection_ids(state, &sync.nacos_adapter_ids_to_drop).await;
        drop_mq_adapters_for_connection_ids(state, &sync.mq_adapter_ids_to_drop).await;
    }
}

/// `config.canonicalized()` (Tauri `save_connections`), and Vue `addConnection`'s
/// blank password for `save_password: false` (that password lives only in the
/// session credentials).
fn normalized(config: &ConnectionConfig) -> ConnectionConfig {
    let mut config = config.canonicalized();
    if !config.save_password {
        config.password.clear();
    }
    config
}

/// The checks of dbx-app `save_connection_configs`, on hydrated configs (the
/// SQLite cipher key is the password).
fn validate(configs: &[ConnectionConfig]) -> Result<(), String> {
    for config in configs {
        if config.db_type == DatabaseType::Sqlite && !db::sqlite_worker::sqlite_ssh_worker_requested(config) {
            db::sqlite::validate_persistent_attachments(
                &config.host,
                &config.password,
                !config.attached_databases.is_empty(),
            )?;
        }
    }
    Ok(())
}

/// Logs the accounts a hydrate found no item for (names only, never values);
/// their fields stay blank and the load goes on.
fn warn_missing(kind: &str, id: &str, missing: Vec<String>) {
    if !missing.is_empty() {
        eprintln!("DBX_GPUI {kind} {id}: missing Keychain items {}", missing.join(", "));
    }
}

// The sidebar layout JSON is typed in `crate::sidebar::layout`; these are P2.2's entry points.
pub use crate::sidebar::layout::{append_connection_to_layout, group_options, sidebar_connection_order};

/// Vue `pasteConnectionClipboard` → `appendConnectionToLayout(layout, copy,
/// sourceGroupId)`: the copy goes to the end of the source's group (which is
/// expanded), or the end of the top level.
fn append_copy_to_layout(layout: Value, source_id: &str, copy_id: &str) -> Value {
    if !layout.is_object() {
        return layout;
    }
    let mut typed = SidebarLayout::from_value(Some(&layout));
    let group_id = typed.connection_group(source_id).flatten().map(str::to_string);
    typed.append_connection(copy_id, group_id.as_deref());
    typed.to_value()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn copy_of_top_level_connection_goes_to_end_of_top_level() {
        let layout = json!({ "groups": [], "order": [{ "type": "connection", "id": "a" }, { "type": "connection", "id": "b" }] });
        let next = append_copy_to_layout(layout, "a", "a2");
        assert_eq!(
            next["order"],
            json!([{ "type": "connection", "id": "a" }, { "type": "connection", "id": "b" },
                { "type": "connection", "id": "a2" }])
        );
    }

    #[test]
    fn copy_in_nested_group_goes_to_that_group() {
        let layout = json!({ "groups": [{ "id": "g1", "collapsed": true }, { "id": "g2", "collapsed": true }],
            "order": [{ "type": "group", "id": "g1", "children": [
                { "type": "group", "id": "g2", "children": [{ "type": "connection", "id": "a" }] },
                { "type": "connection", "id": "b" }] }] });
        let next = append_copy_to_layout(layout, "a", "a2");
        assert_eq!(
            next["order"][0]["children"][0]["children"],
            json!([{ "type": "connection", "id": "a" }, { "type": "connection", "id": "a2" }])
        );
        assert_eq!(next["groups"][0]["collapsed"], json!(true));
        assert_eq!(next["groups"][1]["collapsed"], json!(false));
    }

    #[test]
    fn missing_source_appends_to_top_level() {
        let next = append_copy_to_layout(json!({ "groups": [], "order": [] }), "x", "x2");
        assert_eq!(next["order"], json!([{ "type": "connection", "id": "x2" }]));
    }
}
