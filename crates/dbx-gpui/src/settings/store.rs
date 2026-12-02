//! `SettingsStore`: typed `ui:` rows in dbx-core's `state_store`, cached in
//! memory and written through one ordered writer task.

use std::collections::HashMap;
use std::sync::mpsc as std_mpsc;

use dbx_core::storage::Storage;
use gpui_kit::Global;
use serde_json::Value;
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

use super::keys::{Key, SettingValue};
use super::registry::{known_suffixes, spec_for, Disposition, LegacyTarget, Normalized, SettingKind, REGISTRY};

pub const KEY_PREFIX: &str = "ui:";
pub const SCHEMA_VERSION: u32 = 1;
pub const SCHEMA_KEY: &str = "ui:__schema";
/// Written by the importer (Task 16); loaded at open so a previous import is visible.
pub const IMPORT_KEY: &str = "ui:__import";
/// `PreserveRaw` legacy values live at `ui:legacy:<localStorage key>`.
pub const LEGACY_KEY_PREFIX: &str = "ui:legacy:";
const CONTENT_TYPE: &str = "application/json";

enum WriteOp {
    Save { key: String, value: Vec<u8> },
    Flush(std_mpsc::Sender<Result<(), String>>),
}

pub struct SettingsStore {
    /// Loaded and written values, keyed by the row key without `ui:`.
    values: HashMap<String, Value>,
    /// The stored schema is newer than `SCHEMA_VERSION` (or unreadable):
    /// changes stay in memory and nothing is written.
    read_only: bool,
    writer: mpsc::UnboundedSender<WriteOp>,
}

impl Global for SettingsStore {}

/// The row key without `ui:`; both `"ui:dbx-theme"` and `"dbx-theme"` name the same row.
fn bare(key: &str) -> &str {
    key.strip_prefix(KEY_PREFIX).unwrap_or(key)
}

fn setting_kind(name: &str) -> Option<&'static SettingKind> {
    match &spec_for(name)?.disposition {
        Disposition::Setting(kind) => Some(kind),
        _ => None,
    }
}

impl SettingsStore {
    /// Loads the schema row and every row whose key is known up front (see
    /// `preload_names`) and starts the writer task on `rt`. Blocking: call it
    /// outside the runtime.
    pub fn open(storage: Storage, rt: &'static Runtime) -> Result<SettingsStore, String> {
        let (schema, values) = rt.block_on(load(&storage))?;
        let read_only = match schema {
            Ok(Some(version)) if version > SCHEMA_VERSION => {
                eprintln!("DBX_GPUI settings read-only: {SCHEMA_KEY} = {version} is newer than {SCHEMA_VERSION}");
                true
            }
            Ok(_) => false,
            Err(ref error) => {
                eprintln!("DBX_GPUI settings read-only: unreadable {SCHEMA_KEY}: {error}");
                true
            }
        };
        let (writer, queue) = mpsc::unbounded_channel();
        rt.spawn(run_writer(storage, queue));
        let mut store = SettingsStore { values, read_only, writer };
        if let Ok(stored) = schema {
            let from = stored.unwrap_or(0);
            if !read_only && from < SCHEMA_VERSION {
                migrate(from, &mut store);
                store.write(SCHEMA_KEY, Value::from(SCHEMA_VERSION));
            }
        }
        Ok(store)
    }

    /// The stored value normalized by the key's kind, or the Vue default.
    ///
    /// Panics if `key` is not a registered setting (a programming error the
    /// `key_constants_are_registered_settings` test guards).
    pub fn get<T: SettingValue>(&self, key: Key<T>) -> T {
        let kind = setting_kind(key.name).unwrap_or_else(|| panic!("{} is not a registered setting", key.name));
        self.values
            .get(key.name)
            .and_then(|value| T::from_json(value, kind))
            .or_else(|| T::from_json(&kind.default_value(), kind))
            .unwrap_or_else(|| panic!("default of {} does not fit its type", key.name))
    }

    /// Normalizes (clamps, rounds) and stores `value`. A value the kind
    /// rejects is logged and ignored. Read-only stores keep it in memory only.
    pub fn set<T: SettingValue>(&mut self, key: Key<T>, value: T) {
        let kind = setting_kind(key.name).unwrap_or_else(|| panic!("{} is not a registered setting", key.name));
        match kind.normalize(&value.to_json()) {
            Normalized::Exact(value) | Normalized::Changed(value) => self.write(key.name, value),
            Normalized::Invalid(reason) => eprintln!("DBX_GPUI settings rejected {}: {reason}", key.name),
        }
    }

    /// Writes any `ui:` row (`key` with or without the `ui:` prefix). A value
    /// for a registered setting must pass its kind and is stored normalized;
    /// other rows (`ui:legacy:<key>`, `ui:__import`) are stored as given.
    /// Errors when the store is read-only, for the schema row, or when the
    /// kind rejects the value.
    pub fn set_raw(&mut self, key: &str, value: Value) -> Result<(), String> {
        let name = bare(key);
        if self.read_only {
            return Err(format!(
                "settings are read-only ({SCHEMA_KEY} is newer than {SCHEMA_VERSION}); {name} not written"
            ));
        }
        if name == bare(SCHEMA_KEY) {
            return Err(format!("{SCHEMA_KEY} is managed by the settings store"));
        }
        let value = match setting_kind(name) {
            Some(kind) => match kind.normalize(&value) {
                Normalized::Exact(value) | Normalized::Changed(value) => value,
                Normalized::Invalid(reason) => return Err(format!("{name}: {reason}")),
            },
            None => value,
        };
        self.write(name, value);
        Ok(())
    }

    /// The value as stored (not normalized), loaded at open or written since.
    /// Prefix-keyed rows other than the `known_suffixes` ones are only known
    /// once written in this session.
    pub fn raw(&self, key: &str) -> Option<&Value> {
        self.values.get(bare(key))
    }

    /// Caches a row read after `open` (a prefix-keyed row that is not preloaded) without
    /// writing it. A value written in this session wins: an earlier `set_raw` is kept.
    pub fn insert_loaded(&mut self, key: &str, value: Value) {
        self.values.entry(bare(key).to_string()).or_insert(value);
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Waits until every write queued so far is in the database. Returns the
    /// first write error since the previous flush. Blocking: call it outside
    /// the runtime.
    pub fn flush(&self) -> Result<(), String> {
        let (ack, done) = std_mpsc::channel();
        self.writer.send(WriteOp::Flush(ack)).map_err(|_| "settings writer stopped".to_string())?;
        done.recv().map_err(|_| "settings writer stopped".to_string())?
    }

    fn write(&mut self, key: &str, value: Value) {
        let name = bare(key);
        if !self.read_only {
            let op = WriteOp::Save { key: format!("{KEY_PREFIX}{name}"), value: value.to_string().into_bytes() };
            if self.writer.send(op).is_err() {
                eprintln!("DBX_GPUI settings writer stopped; {name} not written");
            }
        }
        self.values.insert(name.to_string(), value);
    }
}

/// Upgrades rows written by schema `from` to `SCHEMA_VERSION`. Version 0 (no
/// schema row) and 1 share one layout, so there is nothing to convert yet.
fn migrate(from: u32, _store: &mut SettingsStore) {
    debug_assert!(from < SCHEMA_VERSION);
}

type Loaded = (Result<Option<u32>, String>, HashMap<String, Value>);

async fn load(storage: &Storage) -> Result<Loaded, String> {
    let schema = match storage.load_state(SCHEMA_KEY).await? {
        None => Ok(None),
        Some((bytes, _)) => serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|value| value.as_u64())
            .and_then(|version| u32::try_from(version).ok())
            .map(Some)
            .ok_or_else(|| format!("not a version number: {}", String::from_utf8_lossy(&bytes))),
    };
    let mut values = HashMap::new();
    for name in preload_names() {
        let Some((bytes, _)) = storage.load_state(&format!("{KEY_PREFIX}{name}")).await? else {
            continue;
        };
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => {
                values.insert(name, value);
            }
            Err(error) => eprintln!("DBX_GPUI settings ignored unreadable {KEY_PREFIX}{name}: {error}"),
        }
    }
    Ok((schema, values))
}

/// Every row (without `ui:`) whose key is known up front: registered settings,
/// `__import`, and `legacy:<key>` for each `PreserveRaw` key. Prefix keys are
/// included only for the suffixes `known_suffixes` lists.
fn preload_names() -> Vec<String> {
    let mut names = vec![bare(IMPORT_KEY).to_string()];
    for spec in REGISTRY {
        let keys: Vec<String> = if spec.prefix {
            known_suffixes(spec.key).iter().map(|suffix| format!("{}{suffix}", spec.key)).collect()
        } else {
            vec![spec.key.to_string()]
        };
        match spec.disposition {
            Disposition::Setting(_) => names.extend(keys),
            Disposition::Legacy(LegacyTarget::PreserveRaw) => {
                names.extend(keys.iter().map(|key| format!("{}{key}", bare(LEGACY_KEY_PREFIX))))
            }
            Disposition::Legacy(_) | Disposition::Skip(_) => {}
        }
    }
    names
}

async fn run_writer(storage: Storage, mut queue: mpsc::UnboundedReceiver<WriteOp>) {
    let mut failure: Option<String> = None;
    while let Some(op) = queue.recv().await {
        match op {
            WriteOp::Save { key, value } => {
                if let Err(error) = storage.save_state(&key, &value, CONTENT_TYPE).await {
                    eprintln!("DBX_GPUI settings write failed {key}: {error}");
                    failure.get_or_insert(format!("{key}: {error}"));
                }
            }
            WriteOp::Flush(ack) => {
                let _ = ack.send(failure.take().map_or(Ok(()), Err));
            }
        }
    }
}
