//! The `~/.ssh/config` host aliases behind the SSH host inputs of the connection dialog
//! (`loadSshConfigHosts`, `ConnectionDialog.vue:5779-5785`) and of Settings > Tunnels
//! (`TunnelProfileManager.vue:67-81`): read off the foreground thread, a failed read leaves no
//! suggestions.
//!
//! [`SshConfigPath`] points the read at another file. Tests always set it to a temp file. The
//! user's own `~/.ssh/config` is read only after the app opts in with [`ReadUserSshConfig`]
//! (`main.rs`), so no unit or integration test ever opens the developer's file.

use std::future::Future;

use dbx_core::ssh_config::SshConfigHostEntry;
use gpui_kit::{App, Global};

/// The config file to read instead of `~/.ssh/config`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshConfigPath(pub String);

impl Global for SshConfigPath {}

/// The app's opt-in to read the user's `~/.ssh/config` when no [`SshConfigPath`] is set.
pub struct ReadUserSshConfig;

impl Global for ReadUserSshConfig {}

/// `entry.alias` of each host: what the `<datalist>` offers.
pub fn aliases(hosts: &[SshConfigHostEntry]) -> Vec<String> {
    hosts.iter().map(|entry| entry.alias.clone()).collect()
}

/// The aliases an SSH host input lists for the typed `text`: a `<datalist>` shows the options that
/// contain what was typed (case-insensitive), none when nothing is typed that is not already an
/// alias in full.
pub fn suggestions(hosts: &[SshConfigHostEntry], text: &str) -> Vec<String> {
    let typed = text.trim().to_lowercase();
    if hosts.iter().any(|entry| entry.alias == text) {
        return Vec::new();
    }
    hosts
        .iter()
        .map(|entry| entry.alias.as_str())
        .filter(|alias| typed.is_empty() || alias.to_lowercase().contains(&typed))
        .map(str::to_string)
        .collect()
}

/// Reads the hosts on the runtime. Resolves to no hosts when the read fails (or, without a
/// [`SshConfigPath`] and without [`ReadUserSshConfig`], at once).
pub fn load(cx: &App) -> impl Future<Output = Vec<SshConfigHostEntry>> {
    let path = cx.try_global::<SshConfigPath>().map(|path| path.0.clone());
    let user_file = cx.has_global::<ReadUserSshConfig>();
    let task = crate::services::runtime().ok().and_then(|runtime| match path {
        Some(path) => Some(runtime.spawn_blocking(move || dbx_core::ssh_config::list_hosts_at(&path))),
        None if user_file => Some(runtime.spawn_blocking(dbx_core::ssh_config::list_hosts)),
        None => None,
    });
    async move {
        match task {
            Some(task) => task.await.ok().and_then(Result::ok).unwrap_or_default(),
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(alias: &str) -> SshConfigHostEntry {
        SshConfigHostEntry {
            alias: alias.into(),
            host_name: None,
            port: None,
            user: None,
            identity_file: None,
            proxy_jump: None,
        }
    }

    #[test]
    fn suggestions_filter_by_what_is_typed() {
        let hosts = [entry("prod-db"), entry("staging"), entry("Prod-Cache")];
        assert_eq!(suggestions(&hosts, ""), ["prod-db", "staging", "Prod-Cache"]);
        assert_eq!(suggestions(&hosts, "prod"), ["prod-db", "Prod-Cache"]);
        assert_eq!(suggestions(&hosts, "zzz"), Vec::<String>::new());
        // An alias typed in full leaves nothing to offer.
        assert!(suggestions(&hosts, "staging").is_empty());
        assert_eq!(aliases(&hosts), ["prod-db", "staging", "Prod-Cache"]);
    }
}
