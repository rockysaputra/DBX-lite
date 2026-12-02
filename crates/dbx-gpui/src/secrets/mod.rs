//! Secret storage for GPUI: the macOS Keychain in the app, an in-memory store
//! in tests. Account names are documented in `docs/gpui/keychain-accounts.md`.

pub(crate) mod connection;
mod lookup;
mod store;

#[cfg(test)]
pub(crate) use lookup::test_support as lookup_test_support;
pub(crate) use lookup::{scrub_relay, secret_configs, start_scrubbed, LazyScrub};

pub use connection::{
    connection_accounts, connection_secret_values, hydrate_connection, hydrate_tunnel_profile, scrub_text,
    split_connection, split_tunnel_profile, tunnel_profile_accounts, SplitSecrets,
};
#[cfg(target_os = "macos")]
pub use store::{KeychainSecretSink, KeychainSecretStore};
pub use store::{MemorySecretSink, MemorySecretStore, SecretSink, SecretStore};

/// `connection:<connection id>:<key>`; the same string as dbx-core's
/// `connection_secrets::secret_account`.
pub fn connection_account(connection_id: &str, key: &str) -> String {
    dbx_core::connection_secrets::secret_account(connection_id, key)
}

/// `tunnel_profile:<profile id>:<json path>`.
pub fn tunnel_profile_account(profile_id: &str, path: &str) -> String {
    format!("tunnel_profile:{profile_id}:{path}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_helpers_match_doc() {
        assert_eq!(connection_account("c1", "password"), "connection:c1:password");
        assert_eq!(tunnel_profile_account("p", "ssh.password"), "tunnel_profile:p:ssh.password");
    }
}
