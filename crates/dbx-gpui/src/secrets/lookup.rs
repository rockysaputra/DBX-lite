//! The secrets of one connection, for scrubbing error text: the shared lookup (live config plus the
//! saved one hydrated from the vault) and a lazy variant that reads the vault only when an error
//! actually arrives.

use std::sync::Arc;

use dbx_core::models::connection::ConnectionConfig;
use futures::lock::Mutex;

use crate::services::Services;

/// Every copy of the connection that may hold a secret: the live one (with a password typed into
/// the prompt) and the saved one, hydrated from the vault. For scrubbing text only. Runs on the
/// runtime: it takes the repository lock and reads the vault.
pub(crate) async fn secret_configs(services: &Services, connection_id: &str) -> Vec<ConnectionConfig> {
    let mut configs: Vec<ConnectionConfig> =
        services.state.configs.read().await.get(connection_id).cloned().into_iter().collect();
    if let Ok(Some(saved)) = services.connections().get(connection_id).await {
        configs.push(saved);
    }
    configs
}

/// Scrubs error texts of one connection's secrets and reads them (the vault read of
/// [`secret_configs`]) only on the first text it is asked to scrub, so an export that never fails
/// never touches the vault. Cheap to clone; clones share the one read.
#[derive(Clone)]
pub(crate) struct LazyScrub {
    services: Services,
    connection_id: String,
    configs: Arc<Mutex<Option<Arc<Vec<ConnectionConfig>>>>>,
}

impl LazyScrub {
    pub(crate) fn new(services: Services, connection_id: String) -> Self {
        Self { services, connection_id, configs: Arc::default() }
    }

    /// `text` with the connection's secrets (and any URL password it carries) replaced. Runs on the runtime.
    pub(crate) async fn scrub(&self, text: &str) -> String {
        let configs = {
            let mut slot = self.configs.lock().await;
            match &*slot {
                Some(configs) => configs.clone(),
                None => {
                    let configs = Arc::new(secret_configs(&self.services, &self.connection_id).await);
                    *slot = Some(configs.clone());
                    configs
                }
            }
        };
        crate::query::executor::scrub_secrets(text, &configs)
    }
}

/// The synchronous callback a backend export reports through, with its error texts scrubbed lazily.
/// The callback forwards each event to a relay task on the runtime, which passes events without an
/// error text through and scrubs the texts `error_texts` picks out of the others (reading the vault
/// on the first one), in order, into `out`. The relay ends, and `out` closes, when the export drops
/// the callback.
pub(crate) fn scrub_relay<E: Send + 'static>(
    runtime: &tokio::runtime::Runtime,
    scrub: LazyScrub,
    out: futures::channel::mpsc::UnboundedSender<E>,
    error_texts: fn(&mut E) -> Vec<&mut String>,
) -> impl Fn(E) + Send + Sync + 'static {
    use futures::StreamExt;
    let (raw_tx, mut raw_rx) = futures::channel::mpsc::unbounded::<E>();
    runtime.spawn(async move {
        while let Some(mut event) = raw_rx.next().await {
            for text in error_texts(&mut event) {
                *text = scrub.scrub(text).await;
            }
            let _ = out.unbounded_send(event);
        }
    });
    move |event| {
        let _ = raw_tx.unbounded_send(event);
    }
}

/// Starts a backend export through [`scrub_relay`]: `start` runs on the runtime at once, before any
/// vault access (a Cancel pressed while the export starts must find it registered).
pub(crate) fn start_scrubbed<E: Send + 'static>(
    runtime: &'static tokio::runtime::Runtime,
    scrub: LazyScrub,
    out: futures::channel::mpsc::UnboundedSender<E>,
    error_texts: fn(&mut E) -> Vec<&mut String>,
    start: impl FnOnce(Box<dyn Fn(E) + Send + Sync>) + Send + 'static,
) {
    let callback = scrub_relay(runtime, scrub, out, error_texts);
    runtime.spawn(async move { start(Box::new(callback)) });
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use crate::app_paths::AppPaths;
    use crate::secrets::{MemorySecretStore, SecretSink, SecretStore};
    use crate::services::{self, Services};

    /// A memory store that counts its reads (the vault reads an export must not make).
    pub(crate) struct CountingStore {
        inner: MemorySecretStore,
        loads: Arc<AtomicUsize>,
    }

    impl SecretSink for CountingStore {
        fn store(&mut self, account: &str, secret: &str) -> Result<(), String> {
            self.inner.store(account, secret)
        }
    }

    impl SecretStore for CountingStore {
        fn load(&self, account: &str) -> Result<Option<String>, String> {
            self.loads.fetch_add(1, Ordering::SeqCst);
            self.inner.load(account)
        }

        fn delete(&mut self, account: &str) -> Result<(), String> {
            self.inner.delete(account)
        }
    }

    /// Services over a [`CountingStore`] in `dir`, and the read counter.
    pub(crate) fn counting_services(dir: &Path) -> (Services, Arc<AtomicUsize>) {
        let loads = Arc::new(AtomicUsize::new(0));
        let store = CountingStore { inner: MemorySecretStore::default(), loads: loads.clone() };
        let secrets: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(store));
        let services = services::open_with_secrets(AppPaths::at(dir.join("data")), secrets).expect("services");
        (services, loads)
    }

    /// A saved MySQL connection with `password`, written to the repository (and so to the store).
    pub(crate) fn save_connection(services: &Services, id: &str, password: &str) {
        let config = serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "db_type": "mysql", "host": "db.internal", "port": 3306,
            "username": "root", "password": password, "save_password": true,
        }))
        .expect("config");
        services::runtime().expect("runtime").block_on(services.connections().upsert(config)).expect("saved");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::test_support::{counting_services, save_connection};
    use super::*;
    use crate::services;

    #[test]
    fn the_vault_is_read_on_the_first_scrub_only() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (services, loads) = counting_services(dir.path());
        save_connection(&services, "c1", "Lazy-Pw-7731");
        let baseline = loads.load(Ordering::SeqCst);
        let scrub = LazyScrub::new(services.clone(), "c1".into());
        assert_eq!(loads.load(Ordering::SeqCst), baseline, "creating it reads nothing");
        let runtime = services::runtime().expect("runtime");
        let first = runtime.block_on(scrub.scrub("denied for user, password Lazy-Pw-7731"));
        assert!(!first.contains("Lazy-Pw-7731"), "{first}");
        let after_first = loads.load(Ordering::SeqCst);
        assert!(after_first > baseline, "the first text reads the vault");
        let second = runtime.block_on(scrub.clone().scrub("again Lazy-Pw-7731"));
        assert!(!second.contains("Lazy-Pw-7731"), "{second}");
        assert_eq!(loads.load(Ordering::SeqCst), after_first, "later texts, and clones, reuse the one read");
    }

    #[test]
    fn the_relay_scrubs_errors_in_order_and_reads_nothing_for_clean_events() {
        use futures::StreamExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let (services, loads) = counting_services(dir.path());
        save_connection(&services, "c1", "Relay-Pw-5090");
        let baseline = loads.load(Ordering::SeqCst);
        let runtime = services::runtime().expect("runtime");
        let (out, mut events) = futures::channel::mpsc::unbounded::<(u32, Option<String>)>();
        let callback =
            scrub_relay(runtime, LazyScrub::new(services, "c1".into()), out, |event| event.1.iter_mut().collect());
        callback((1, None));
        callback((2, None));
        let clean_reads = {
            let first = runtime.block_on(events.next());
            let second = runtime.block_on(events.next());
            assert_eq!((first, second), (Some((1, None)), Some((2, None))));
            loads.load(Ordering::SeqCst)
        };
        assert_eq!(clean_reads, baseline, "events without an error text never touch the vault");
        callback((3, Some("login failed, password Relay-Pw-5090".into())));
        drop(callback);
        let failed = runtime.block_on(events.next()).expect("the error event");
        assert_eq!(failed.0, 3);
        assert!(!failed.1.unwrap().contains("Relay-Pw-5090"));
        assert!(loads.load(Ordering::SeqCst) > baseline, "the error read the vault");
        assert!(runtime.block_on(events.next()).is_none(), "the relay closes with the callback");
    }
}
