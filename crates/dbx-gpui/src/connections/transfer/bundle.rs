//! Connection export: the file content `exportConnectionsToFile` writes.
//!
//! Mirrors `stores/connectionStore.ts` `exportConnectionsToFile` :8561-8602 and
//! `lib/connection/connectionConfigTransfer.ts` (`snapshotConnectionsForExport` :55,
//! `buildConnectionConfigBundle` :63). `tests/connection_transfer.rs` replays the fixture's `bundle`
//! and `snapshot` cases.
//!
//! Secrets: the bundle holds every selected password in memory (Vue exports them too, that is the
//! point of the passphrase). Nothing here logs, prints or persists; the types print counts only.
//! PBKDF2 and AES are heavy: [`export_file_content`] runs on `services::runtime()`'s blocking pool.

use std::collections::HashSet;
use std::fmt;

use dbx_core::models::connection::{ConnectionConfig, TransportLayerConfig};
use serde_json::{json, Value};

use super::{encrypt_config, select_bundle, ConnectionBundle, TransferError};
use crate::connections::timeout_inheritance::{global_timeouts, inherit_ids, CONNECT_IDS_KEY, QUERY_IDS_KEY};
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::layout::SidebarLayout;

/// `defaultPath` of the save panel.
pub const DEFAULT_FILE_NAME: &str = "dbx-connections.json";

/// How the file is protected (`ConnectionExportProtection`).
#[derive(Clone, PartialEq, Eq)]
pub enum ExportProtection {
    /// The passphrase is held for this export only.
    Encrypted(String),
    Plaintext,
}

/// The passphrase never prints.
impl fmt::Debug for ExportProtection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExportProtection::Encrypted(_) => f.write_str("ExportProtection::Encrypted(..)"),
            ExportProtection::Plaintext => f.write_str("ExportProtection::Plaintext"),
        }
    }
}

/// What `snapshotConnectionsForExport` reads: the global timeouts and which connections inherit
/// them (GPUI keeps both in the editor settings, not in `ConnectionConfig`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportTimeouts {
    pub connect_secs: u64,
    pub query_secs: u64,
    pub connect_inherit: HashSet<String>,
    pub query_inherit: HashSet<String>,
}

impl ExportTimeouts {
    /// `settingsStore.editorSettings.globalConnectTimeoutSecs` / `globalQueryTimeoutSecs` and the
    /// inherit lists.
    pub fn from_settings(settings: &EditorSettingsView) -> ExportTimeouts {
        let global = global_timeouts(settings);
        ExportTimeouts {
            connect_secs: global.connect_secs,
            query_secs: global.query_secs,
            connect_inherit: inherit_ids(settings, CONNECT_IDS_KEY).into_iter().collect(),
            query_inherit: inherit_ids(settings, QUERY_IDS_KEY).into_iter().collect(),
        }
    }
}

/// `snapshotConnectionsForExport`: each connection as JSON with the effective timeout values (an
/// inheriting connection exports the global number, so older DBX versions that ignore the flags
/// still get it) and the two inherit flags `normalizeConnection` gives every Vue connection.
pub fn snapshot_connections(connections: &[ConnectionConfig], timeouts: &ExportTimeouts) -> Vec<Value> {
    connections
        .iter()
        .map(|connection| {
            let mut value = serde_json::to_value(connection).expect("a connection serializes");
            let connect_inherit = timeouts.connect_inherit.contains(&connection.id);
            let query_inherit = timeouts.query_inherit.contains(&connection.id);
            let object = value.as_object_mut().expect("object");
            object.insert("connect_timeout_inherit".into(), json!(connect_inherit));
            object.insert("query_timeout_inherit".into(), json!(query_inherit));
            if connect_inherit {
                object.insert("connect_timeout_secs".into(), json!(timeouts.connect_secs));
            }
            if query_inherit {
                object.insert("query_timeout_secs".into(), json!(timeouts.query_secs));
            }
            value
        })
        .collect()
}

/// `buildConnectionConfigBundle(snapshotConnectionsForExport(...), layout, profiles, selected)`:
/// `{connections, layout, tunnelProfiles}` of the `selected` connections (all when `None`), the
/// layout pruned to them (an empty one when there is none) and only the tunnel profiles they
/// reference, each once.
pub fn build_bundle(
    connections: &[ConnectionConfig],
    layout: Option<&SidebarLayout>,
    profiles: &[TransportLayerConfig],
    selected: Option<&[String]>,
    timeouts: &ExportTimeouts,
) -> Value {
    let all = ConnectionBundle {
        connections: connections.to_vec(),
        layout: layout.cloned(),
        tunnel_profiles: profiles.to_vec(),
        ..ConnectionBundle::default()
    };
    let picked = select_bundle(&all, selected);
    // `filterSidebarLayoutByConnectionIds` without a layout (`sidebarLayout.ts:117-121`): no
    // groups, the selected connections in order.
    let layout = picked.layout.map_or_else(
        || {
            let order: Vec<Value> =
                picked.connections.iter().map(|c| json!({ "type": "connection", "id": c.id })).collect();
            SidebarLayout::from_value(Some(&json!({ "groups": [], "order": order }))).to_value()
        },
        |layout| layout.to_value(),
    );
    json!({
        "connections": snapshot_connections(&picked.connections, timeouts),
        "layout": layout,
        "tunnelProfiles": serde_json::to_value(&picked.tunnel_profiles).expect("profiles serialize"),
    })
}

/// The text of the file: `JSON.stringify(exportData, null, 2)`, or for the encrypted mode the
/// payload of `encryptConfig(JSON.stringify(exportData), passphrase)` printed with indent 2.
/// An empty passphrase is `passphrase_required` ([`TransferError::PassphraseRequired`]).
pub fn export_file_content(bundle: &Value, protection: &ExportProtection) -> Result<String, TransferError> {
    match protection {
        ExportProtection::Plaintext => serde_json::to_string_pretty(bundle).map_err(|_| TransferError::Unreadable),
        ExportProtection::Encrypted(passphrase) => {
            if passphrase.is_empty() {
                return Err(TransferError::PassphraseRequired);
            }
            let json_text = serde_json::to_string(bundle).map_err(|_| TransferError::Unreadable)?;
            let payload = encrypt_config(&json_text, passphrase)?;
            serde_json::to_string_pretty(&payload).map_err(|_| TransferError::Unreadable)
        }
    }
}

/// `exportConnectionsToFile`'s data step: the saved connections with their Keychain passwords
/// (`ConnectionRepository::load_all` reads them through the secret store), the shared tunnel
/// profiles with theirs, and the stored sidebar layout reconciled with the connections, built into
/// the bundle JSON. Runs on `services::runtime()`; the result holds secrets, keep it only as long
/// as the export takes.
pub async fn collect_export_bundle(
    services: &crate::services::Services,
    selected: Option<&[String]>,
    timeouts: &ExportTimeouts,
) -> Result<Value, String> {
    let repository = services.connections();
    let connections = repository.load_all().await?;
    let profiles = repository.load_tunnel_profiles().await?;
    let stored = repository.load_layout().await?;
    let ids: Vec<String> = connections.iter().map(|connection| connection.id.clone()).collect();
    let layout = SidebarLayout::from_value(stored.as_ref()).reconcile(&ids);
    Ok(build_bundle(&connections, Some(&layout), &profiles, selected, timeouts))
}
