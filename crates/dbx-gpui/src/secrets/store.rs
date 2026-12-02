use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Mutex, PoisonError};

/// Receives secrets (the importer's write-only view of a store).
pub trait SecretSink {
    /// Creates or updates the item for `account`. A buffering sink only
    /// records it: nothing is saved until [`SecretSink::flush`].
    fn store(&mut self, account: &str, secret: &str) -> Result<(), String>;

    /// Saves every `store`/`delete` made so far. A sink that writes on each
    /// call has nothing to do; a buffering sink (the Keychain vault) writes
    /// here, once.
    fn flush(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// Reads, writes and deletes secrets by account. Errors never contain the
/// secret value.
///
/// `store` and `delete` may be buffered: callers must call
/// [`SecretSink::flush`] after a batch of changes and before relying on them
/// being saved (for example before writing the blanked configs to Storage).
/// Until then `load` on the same instance already sees them.
pub trait SecretStore: SecretSink + Send + Sync {
    /// The secret for `account`, or `None` when there is no item.
    fn load(&self, account: &str) -> Result<Option<String>, String>;
    /// Removes the item for `account`; a missing account is `Ok`.
    fn delete(&mut self, account: &str) -> Result<(), String>;
}

/// In-memory store for tests and inspection. Never touches the Keychain.
#[derive(Default)]
pub struct MemorySecretStore {
    pub items: BTreeMap<String, String>,
}

impl std::fmt::Debug for MemorySecretStore {
    /// Prints the item count only, never an account or a value.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemorySecretStore").field("items", &self.items.len()).finish()
    }
}

/// Importer name for [`MemorySecretStore`].
pub type MemorySecretSink = MemorySecretStore;

impl SecretSink for MemorySecretStore {
    fn store(&mut self, account: &str, secret: &str) -> Result<(), String> {
        self.items.insert(account.to_string(), secret.to_string());
        Ok(())
    }
}

impl SecretStore for MemorySecretStore {
    fn load(&self, account: &str) -> Result<Option<String>, String> {
        Ok(self.items.get(account).cloned())
    }

    fn delete(&mut self, account: &str) -> Result<(), String> {
        self.items.remove(account);
        Ok(())
    }
}

/// Account of the single Keychain item that holds every secret of a service.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) const VAULT_ACCOUNT: &str = "vault";

/// Where the vault bytes live: one item, read and written whole.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) trait VaultBackend: Send + Sync {
    /// The vault bytes, or `None` when there is no vault item yet.
    fn read_vault(&self) -> Result<Option<Vec<u8>>, String>;
    /// Creates or replaces the vault item.
    fn write_vault(&self, data: &[u8]) -> Result<(), String>;
}

type Vault = BTreeMap<String, String>;

#[derive(Default)]
struct VaultState {
    /// The vault as last read or written; `None` until the first read.
    cache: Option<Vault>,
    /// Changes not yet written: `Some` stores, `None` deletes.
    pending: BTreeMap<String, Option<String>>,
}

/// Every secret of `service` as one JSON object (`account -> secret`) in a
/// single backend item. Read lazily once, then served from memory.
/// `store`/`delete` only record the change (`load` sees it at once);
/// [`SecretSink::flush`] re-reads the item, applies every pending change and
/// writes the whole object back once, so entries another process added
/// meanwhile survive.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) struct VaultStore<B> {
    service: String,
    backend: B,
    state: Mutex<VaultState>,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl<B: VaultBackend> VaultStore<B> {
    pub(crate) fn new(service: &str, backend: B) -> Self {
        Self { service: service.to_string(), backend, state: Mutex::default() }
    }

    /// Reads and parses the vault. A missing item is empty; bytes that are not
    /// a JSON object of strings are an error (the parser's message is not
    /// used: it can quote the content).
    fn read(&self) -> Result<Vault, String> {
        match self.backend.read_vault()? {
            None => Ok(Vault::new()),
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| {
                format!(
                    "The Keychain vault of {} is not a JSON object of strings; refusing to read or overwrite it.",
                    self.service
                )
            }),
        }
    }

    fn change(&mut self, account: &str, secret: Option<&str>) {
        let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        state.pending.insert(account.to_string(), secret.map(str::to_string));
    }
}

impl<B: VaultBackend> SecretSink for VaultStore<B> {
    fn store(&mut self, account: &str, secret: &str) -> Result<(), String> {
        self.change(account, Some(secret));
        Ok(())
    }

    /// Re-reads the vault, applies the pending changes and writes it back when
    /// anything changed: one read and at most one write. Changes that are all
    /// no-ops against the cached vault (re-storing the same value, deleting
    /// an absent account) do no I/O: nothing would be written, so nothing
    /// another process wrote can be lost. On failure the changes are dropped
    /// and the cache is cleared, so the next load reads what the backend
    /// really holds.
    fn flush(&mut self) -> Result<(), String> {
        let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        let no_op = state.pending.is_empty()
            || state.cache.as_ref().is_some_and(|vault| {
                state.pending.iter().all(|(account, secret)| vault.get(account) == secret.as_ref())
            });
        if no_op {
            state.pending.clear();
            return Ok(());
        }
        let result = self.read().and_then(|mut vault| {
            let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
            let mut changed = false;
            for (account, secret) in &state.pending {
                changed |= match secret {
                    Some(secret) => vault.insert(account.clone(), secret.clone()).as_ref() != Some(secret),
                    None => vault.remove(account).is_some(),
                };
            }
            if changed {
                let bytes = serde_json::to_vec(&vault)
                    .map_err(|_| format!("Could not encode the Keychain vault of {}.", self.service))?;
                self.backend.write_vault(&bytes)?;
            }
            Ok(vault)
        });
        let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        state.pending.clear();
        state.cache = result.as_ref().ok().cloned();
        result.map(drop)
    }
}

impl<B: VaultBackend> SecretStore for VaultStore<B> {
    fn load(&self, account: &str) -> Result<Option<String>, String> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(secret) = state.pending.get(account) {
            return Ok(secret.clone());
        }
        if state.cache.is_none() {
            state.cache = Some(self.read()?);
        }
        Ok(state.cache.as_ref().and_then(|vault| vault.get(account).cloned()))
    }

    fn delete(&mut self, account: &str) -> Result<(), String> {
        self.change(account, None);
        Ok(())
    }
}

/// Counts only: never the accounts' values.
impl<B> fmt::Debug for VaultStore<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        f.debug_struct("VaultStore")
            .field("service", &self.service)
            .field("cached_accounts", &state.cache.as_ref().map(BTreeMap::len))
            .field("pending_changes", &state.pending.len())
            .finish()
    }
}

/// The generic-password item `(service, "vault")` in the login Keychain.
#[cfg(target_os = "macos")]
struct KeychainVault {
    service: String,
}

/// `errSecItemNotFound`.
#[cfg(target_os = "macos")]
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

#[cfg(target_os = "macos")]
impl VaultBackend for KeychainVault {
    fn read_vault(&self) -> Result<Option<Vec<u8>>, String> {
        match security_framework::passwords::get_generic_password(&self.service, VAULT_ACCOUNT) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(error) => Err(format!("Keychain read failed for {}: {error}", self.service)),
        }
    }

    fn write_vault(&self, data: &[u8]) -> Result<(), String> {
        security_framework::passwords::set_generic_password(&self.service, VAULT_ACCOUNT, data)
            .map_err(|error| format!("Keychain write failed for {}: {error}", self.service))
    }
}

/// macOS Keychain secrets under `service`, all in the one generic-password
/// item `(service, "vault")` (see `docs/gpui/keychain-accounts.md`).
/// `store`/`delete` are buffered; nothing is saved without a successful
/// [`SecretSink::flush`].
#[cfg(target_os = "macos")]
#[derive(Debug)]
pub struct KeychainSecretStore(VaultStore<KeychainVault>);

/// Importer name for [`KeychainSecretStore`].
#[cfg(target_os = "macos")]
pub type KeychainSecretSink = KeychainSecretStore;

#[cfg(target_os = "macos")]
impl KeychainSecretStore {
    pub fn new(service: &str) -> Self {
        Self(VaultStore::new(service, KeychainVault { service: service.to_string() }))
    }
}

#[cfg(target_os = "macos")]
impl SecretSink for KeychainSecretStore {
    fn store(&mut self, account: &str, secret: &str) -> Result<(), String> {
        self.0.store(account, secret)
    }

    fn flush(&mut self) -> Result<(), String> {
        self.0.flush()
    }
}

#[cfg(target_os = "macos")]
impl SecretStore for KeychainSecretStore {
    fn load(&self, account: &str) -> Result<Option<String>, String> {
        self.0.load(account)
    }

    fn delete(&mut self, account: &str) -> Result<(), String> {
        self.0.delete(account)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;

    const SERVICE: &str = "com.dbx.lite.gpui-dev.unit";

    #[derive(Default)]
    struct Inner {
        data: Mutex<Option<Vec<u8>>>,
        reads: AtomicUsize,
        writes: AtomicUsize,
        fail_writes: bool,
    }

    /// In-memory vault item counting reads and writes; clones share it so a
    /// test can inspect it.
    #[derive(Clone, Default)]
    struct MemoryVault(Arc<Inner>);

    impl MemoryVault {
        fn with(data: &[u8]) -> Self {
            let vault = Self::default();
            vault.set(data);
            vault
        }
        fn failing_writes(data: &[u8]) -> Self {
            Self(Arc::new(Inner { data: Mutex::new(Some(data.to_vec())), fail_writes: true, ..Default::default() }))
        }
        fn set(&self, data: &[u8]) {
            *self.0.data.lock().unwrap() = Some(data.to_vec());
        }
        fn json(&self) -> serde_json::Value {
            serde_json::from_slice(self.0.data.lock().unwrap().as_ref().expect("vault item")).unwrap()
        }
        fn raw(&self) -> Option<Vec<u8>> {
            self.0.data.lock().unwrap().clone()
        }
        fn io(&self) -> (usize, usize) {
            (self.0.reads.load(Ordering::SeqCst), self.0.writes.load(Ordering::SeqCst))
        }
    }

    impl VaultBackend for MemoryVault {
        fn read_vault(&self) -> Result<Option<Vec<u8>>, String> {
            self.0.reads.fetch_add(1, Ordering::SeqCst);
            Ok(self.raw())
        }
        fn write_vault(&self, data: &[u8]) -> Result<(), String> {
            if self.0.fail_writes {
                return Err("write refused".into());
            }
            self.0.writes.fetch_add(1, Ordering::SeqCst);
            self.set(data);
            Ok(())
        }
    }

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn memory_store_round_trip() {
        let mut store = MemorySecretStore::default();
        store.store("connection:c1:password", "pw").unwrap();
        assert_eq!(store.load("connection:c1:password").unwrap().as_deref(), Some("pw"));
        store.delete("connection:c1:password").unwrap();
        assert_eq!(store.load("connection:c1:password").unwrap(), None);
        store.delete("connection:c1:password").unwrap();
        store.flush().unwrap();
    }

    #[test]
    fn vault_store_is_send_and_sync() {
        assert_send_sync::<VaultStore<MemoryVault>>();
        #[cfg(target_os = "macos")]
        assert_send_sync::<KeychainSecretStore>();
    }

    #[test]
    fn vault_is_read_once_and_loads_come_from_the_cache() {
        let vault = MemoryVault::with(br#"{"connection:a:password":"pa","connection:b:password":"pb"}"#);
        let store = VaultStore::new(SERVICE, vault.clone());
        assert_eq!(vault.io(), (0, 0), "lazy: nothing read before the first load");
        assert_eq!(store.load("connection:a:password").unwrap().as_deref(), Some("pa"));
        assert_eq!(store.load("connection:b:password").unwrap().as_deref(), Some("pb"));
        assert_eq!(store.load("connection:c:password").unwrap(), None);
        assert_eq!(vault.io(), (1, 0));
    }

    #[test]
    fn a_missing_vault_is_empty() {
        let vault = MemoryVault::default();
        let mut store = VaultStore::new(SERVICE, vault.clone());
        assert_eq!(store.load("connection:a:password").unwrap(), None);
        store.delete("connection:a:password").unwrap();
        store.flush().unwrap();
        assert_eq!(vault.io().1, 0, "deleting a missing account writes nothing");
        assert_eq!(vault.raw(), None);
    }

    #[test]
    fn changes_are_buffered_and_flush_writes_the_whole_vault_once() {
        let vault = MemoryVault::with(br#"{"existing":"keep","gone":"x"}"#);
        let mut store = VaultStore::new(SERVICE, vault.clone());
        for i in 0..50 {
            store.store(&format!("connection:c{i}:password"), &format!("pw{i}")).unwrap();
        }
        store.delete("gone").unwrap();
        assert_eq!(vault.io(), (0, 0), "nothing touches the backend before flush");
        assert_eq!(store.load("connection:c7:password").unwrap().as_deref(), Some("pw7"));
        assert_eq!(store.load("gone").unwrap(), None, "a pending delete is visible");
        assert_eq!(store.load("existing").unwrap().as_deref(), Some("keep"));
        store.flush().unwrap();
        assert_eq!(vault.io(), (2, 1), "one read for the load, one re-read and one write for the flush");
        let json = vault.json();
        assert_eq!(json.as_object().unwrap().len(), 51);
        assert_eq!(json["existing"], "keep");
        assert_eq!(json["connection:c49:password"], "pw49");
        assert!(json.get("gone").is_none());

        store.flush().unwrap();
        assert_eq!(vault.io(), (2, 1), "a flush with nothing pending does nothing");
        store.store("existing", "keep").unwrap();
        store.delete("never-stored").unwrap();
        store.flush().unwrap();
        assert_eq!(vault.io(), (2, 1), "no-op changes against the cache do no I/O");
        assert_eq!(store.load("existing").unwrap().as_deref(), Some("keep"));
        assert_eq!(store.load("connection:c49:password").unwrap().as_deref(), Some("pw49"));
    }

    #[test]
    fn deleting_the_last_entry_keeps_an_empty_vault() {
        let vault = MemoryVault::with(br#"{"a":"1"}"#);
        let mut store = VaultStore::new(SERVICE, vault.clone());
        store.delete("a").unwrap();
        store.flush().unwrap();
        assert_eq!(vault.raw().as_deref(), Some(&b"{}"[..]));
    }

    #[test]
    fn a_flush_merges_into_the_vault_as_it_is_now() {
        let vault = MemoryVault::with(br#"{"a":"1"}"#);
        let mut store = VaultStore::new(SERVICE, vault.clone());
        assert_eq!(store.load("a").unwrap().as_deref(), Some("1"));
        // Another process (the importer) rewrites the vault meanwhile.
        vault.set(br#"{"a":"1","imported":"x"}"#);
        store.store("b", "2").unwrap();
        store.flush().unwrap();
        assert_eq!(vault.json(), serde_json::json!({ "a": "1", "b": "2", "imported": "x" }));
        assert_eq!(store.load("imported").unwrap().as_deref(), Some("x"));
    }

    #[test]
    fn a_corrupt_vault_is_an_error_naming_the_service_and_is_never_overwritten() {
        for corrupt in [&b"not json hunter2"[..], br#"{"a":12345}"#, br#"["hunter2"]"#, b"\xff\xfe"] {
            let vault = MemoryVault::with(corrupt);
            let mut store = VaultStore::new(SERVICE, vault.clone());
            let error = store.load("a").unwrap_err();
            assert!(error.contains(SERVICE), "{error}");
            assert!(!error.contains("hunter2") && !error.contains("12345"), "{error}");
            store.store("a", "new").unwrap();
            store.delete("b").unwrap();
            let error = store.flush().unwrap_err();
            assert!(error.contains(SERVICE), "{error}");
            assert_eq!(vault.io().1, 0);
            assert_eq!(vault.raw().as_deref(), Some(corrupt));
        }
    }

    #[test]
    fn a_failed_flush_is_an_error_and_its_changes_are_dropped() {
        let vault = MemoryVault::failing_writes(br#"{"a":"old"}"#);
        let mut store = VaultStore::new(SERVICE, vault.clone());
        store.store("a", "new-secret").unwrap();
        let error = store.flush().unwrap_err();
        assert!(error.contains("write refused") && !error.contains("new-secret"), "{error}");
        assert_eq!(store.load("a").unwrap().as_deref(), Some("old"));
        store.flush().unwrap();
    }

    #[test]
    fn debug_never_prints_secrets() {
        let vault = MemoryVault::with(br#"{"a":"cached-secret"}"#);
        let mut store = VaultStore::new(SERVICE, vault);
        store.load("a").unwrap();
        store.store("b", "pending-secret").unwrap();
        let debug = format!("{store:?}");
        assert!(debug.contains(SERVICE), "{debug}");
        assert!(!debug.contains("cached-secret") && !debug.contains("pending-secret"), "{debug}");
        let mut memory = MemorySecretStore::default();
        memory.store("account", "memory-secret").unwrap();
        let debug = format!("{memory:?}");
        assert!(!debug.contains("memory-secret") && !debug.contains("account"), "{debug}");
        #[cfg(target_os = "macos")]
        {
            let debug = format!("{:?}", KeychainSecretStore::new(SERVICE));
            assert!(debug.contains(SERVICE), "{debug}");
        }
    }

    /// A repository save buffers every split secret and flushes, then deletes
    /// the stale accounts and flushes again: one re-read and at most one write
    /// per phase (new secrets, then stale deletes); a flush with only no-op
    /// changes does no I/O.
    #[test]
    fn a_connection_save_reads_and_writes_the_vault_once_per_phase() {
        use dbx_core::models::connection::ConnectionConfig;

        let dir = tempfile::tempdir().unwrap();
        let services =
            crate::services::open(crate::app_paths::AppPaths::at(dir.path().join("data"))).expect("open services");
        let vault = MemoryVault::default();
        let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(VaultStore::new(SERVICE, vault.clone())));
        let repo = crate::connections::ConnectionRepository::new(services.state.clone(), store);
        let configs = |password: &str| -> Vec<ConnectionConfig> {
            (0..20)
                .map(|i| {
                    serde_json::from_value(serde_json::json!({
                        "id": format!("c{i}"), "name": "n", "host": "h", "port": 3306, "username": "u",
                        "password": format!("{password}{i}"), "database": null, "db_type": "mysql",
                        "transport_layers": [{ "type": "ssh", "id": "hop", "host": "j", "password": format!("ssh{i}") }]
                    }))
                    .unwrap()
                })
                .collect()
        };
        let rt = crate::services::runtime().expect("runtime");

        rt.block_on(repo.save_all(&configs("pw"))).unwrap();
        assert_eq!(vault.io(), (1, 1));
        assert_eq!(vault.json()["connection:c3:password"], "pw3");
        assert_eq!(vault.json().as_object().unwrap().len(), 40);

        // The previous configs hydrate from the cache; the store flush re-reads once.
        rt.block_on(repo.save_all(&configs("new"))).unwrap();
        assert_eq!(vault.io(), (2, 2));
        assert_eq!(vault.json()["connection:c3:password"], "new3");

        rt.block_on(repo.save_all(&configs("new"))).unwrap();
        assert_eq!(vault.io(), (2, 2), "an unchanged save does no Keychain I/O");

        rt.block_on(repo.save_all(&configs("new")[..5])).unwrap();
        assert_eq!(vault.io(), (3, 3));
        assert_eq!(vault.json().as_object().unwrap().len(), 10, "removed connections' secrets are deleted");

        // Mixed change: c0 gets a new password and loses its SSH layer, so both phases write.
        let mut mixed = configs("new")[..5].to_vec();
        mixed[0].password = "changed".into();
        mixed[0].transport_layers.clear();
        rt.block_on(repo.save_all(&mixed)).unwrap();
        assert_eq!(vault.io(), (5, 5), "one re-read and one write per phase");
        assert_eq!(vault.json()["connection:c0:password"], "changed");
        assert_eq!(vault.json().as_object().unwrap().len(), 9);
    }

    /// Touches the real login Keychain, only under the test service; the guard
    /// deletes that service's `vault` item even when an assertion fails.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "writes to the login Keychain"]
    fn keychain_store_round_trip() {
        const SERVICE: &str = "com.dbx.lite.gpui-dev.test";

        struct Cleanup;
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = security_framework::passwords::delete_generic_password(SERVICE, VAULT_ACCOUNT);
            }
        }

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let account = format!("dbx-gpui-test-{}-{nanos}", std::process::id());
        let _cleanup = Cleanup;

        let mut store = KeychainSecretStore::new(SERVICE);
        store.store(&account, "pw").unwrap();
        assert_eq!(store.load(&account).unwrap().as_deref(), Some("pw"));
        assert_eq!(KeychainSecretStore::new(SERVICE).load(&account).unwrap(), None, "not saved before flush");
        store.flush().unwrap();
        assert_eq!(KeychainSecretStore::new(SERVICE).load(&account).unwrap().as_deref(), Some("pw"));
        store.delete(&account).unwrap();
        assert_eq!(store.load(&account).unwrap(), None);
        store.flush().unwrap();
        assert_eq!(KeychainSecretStore::new(SERVICE).load(&account).unwrap(), None);
        store.delete(&account).unwrap();
        store.flush().unwrap();
    }
}
