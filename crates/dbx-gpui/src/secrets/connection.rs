//! Per-connection and per-tunnel-profile secret split and hydrate. One set of
//! rules serves the GPUI save/load path (`split_connection`,
//! `hydrate_connection`, ...) and the importer (`crate::import::secrets`, which
//! runs the same JSON functions on `dbx.db` rows). Account names and the
//! placeholder rule are documented in `docs/gpui/keychain-accounts.md`.
//!
//! A secret is either a whole field (blanked to `""`, `null` for a number or
//! `connection_string` / `init_script`, `[]` for an array) or the secret part of
//! a free-text field, replaced by the placeholder `$dbx-secret(<suffix>)` and
//! stored as `<json path>#<suffix>`. Hydrate fills blank fields and replaces each
//! placeholder from the store, so `hydrate(split(c).blanked) == c`.

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Mutex;

use dbx_core::connection_secrets::{
    CASSANDRA_KEYSTORE_PASSWORD_KEY, CASSANDRA_TRUSTSTORE_PASSWORD_KEY, CONNECTION_STRING_KEY, INIT_SCRIPT_KEY,
    MAIN_PASSWORD_KEY, MQTT_AUTH_PASSWORD_KEY, MQ_AUTH_API_KEY_VALUE_KEY, MQ_AUTH_CLIENT_SECRET_KEY,
    MQ_AUTH_PASSWORD_KEY, MQ_AUTH_TOKEN_KEY, MQ_TOKEN_SIGNING_KEY, NACOS_AUTH_PASSWORD_KEY,
    NACOS_RNACOS_CONSOLE_PASSWORD_KEY, REDIS_SENTINEL_PASSWORD_KEY, TRANSPORT_LAYER_SECRET_PREFIX,
};
use dbx_core::models::connection::{ConnectionConfig, DatabaseType, TransportLayerConfig};
use serde_json::{Map, Value};

use super::{connection_account, tunnel_profile_account, SecretSink, SecretStore};

/// A connection with every secret blanked, and the secrets by Keychain account.
pub struct SplitSecrets {
    pub blanked: ConnectionConfig,
    pub secrets: Vec<(String /* account */, String /* value */)>,
}

/// Splits `config` for saving: `blanked` goes to dbx-core `Storage`, `secrets`
/// to the Keychain. When `save_password` is false, `password` and the live Nacos
/// auth passwords are dropped (blanked, not stored), as dbx-core does.
pub fn split_connection(config: &ConnectionConfig) -> SplitSecrets {
    let split = || -> Result<SplitSecrets, String> {
        let mut map = connection_map(config)?;
        let split = split_connection_json(&config.id, &mut map, TopLevel::Live);
        Ok(SplitSecrets { blanked: connection_from_map(map, config)?, secrets: split.secrets })
    };
    // A serialized ConnectionConfig always deserializes (the Redis grouping, the
    // only validated field, is carried over unchanged); this fallback only keeps
    // the function total.
    split().unwrap_or_else(|_| SplitSecrets { blanked: blank_known_fields(config), secrets: Vec::new() })
}

/// Fills every blank secret field and placeholder of `config` from `store`.
/// Returns the accounts of placeholders that have no item. Such a placeholder
/// stays in the text, so the next save keeps it and the secret is not lost. A
/// blank whole field with no item stays blank and is not reported (it may
/// have been empty).
pub fn hydrate_connection(config: &mut ConnectionConfig, store: &dyn SecretStore) -> Result<Vec<String>, String> {
    let mut map = connection_map(config)?;
    let missing = hydrate_connection_json(&config.id, &mut map, store)?;
    *config = connection_from_map(map, config)?;
    Ok(missing)
}

/// Every account `split_connection` could emit for this config's shape: the
/// fixed dbx-core keys (`password` included even when `save_password` is false,
/// so a save can delete a stale item), each transport layer's keys, the
/// external-config keys of its database type, and every whole-field and
/// free-text account present in `config` (hydrated or blanked).
pub fn connection_accounts(config: &ConnectionConfig) -> Vec<String> {
    let id = config.id.as_str();
    let split = split_connection(config);
    let mut accounts: BTreeSet<String> = split.secrets.into_iter().map(|(account, _)| account).collect();
    let type_keys: &[&str] = match config.db_type {
        DatabaseType::MessageQueue => &[
            MQ_AUTH_TOKEN_KEY,
            MQ_AUTH_PASSWORD_KEY,
            MQ_AUTH_API_KEY_VALUE_KEY,
            MQ_AUTH_CLIENT_SECRET_KEY,
            MQ_TOKEN_SIGNING_KEY,
        ],
        DatabaseType::Nacos => &[NACOS_AUTH_PASSWORD_KEY, NACOS_RNACOS_CONSOLE_PASSWORD_KEY],
        DatabaseType::Mqtt => &[MQTT_AUTH_PASSWORD_KEY],
        DatabaseType::Cassandra => &[CASSANDRA_TRUSTSTORE_PASSWORD_KEY, CASSANDRA_KEYSTORE_PASSWORD_KEY],
        _ => &[],
    };
    let fixed = [MAIN_PASSWORD_KEY, REDIS_SENTINEL_PASSWORD_KEY, CONNECTION_STRING_KEY, INIT_SCRIPT_KEY];
    accounts.extend(fixed.iter().chain(type_keys).map(|key| connection_account(id, key)));
    for (index, layer) in config.transport_layers.iter().enumerate() {
        if let Ok(Value::Object(layer)) = serde_json::to_value(layer) {
            for field in LAYER_SECRET_FIELDS {
                if let Some(key) = transport_layer_key(index, &layer, field) {
                    accounts.insert(connection_account(id, &key));
                }
            }
        }
    }
    // The slots hydrate reads in the blanked form: whole fields, placeholders,
    // external-config and client-property secrets.
    let recorder = Recorder::default();
    let mut blanked = split.blanked;
    let _ = hydrate_connection(&mut blanked, &recorder);
    accounts.extend(recorder.accounts.into_inner().unwrap_or_default());
    accounts.into_iter().collect()
}

/// Splits a shared tunnel profile: every secret-named field and free-text part
/// moves to `tunnel_profile:<profile id>:<path>`.
pub fn split_tunnel_profile(profile: &TransportLayerConfig) -> (TransportLayerConfig, Vec<(String, String)>) {
    let id = profile.id();
    let split = || -> Result<(TransportLayerConfig, Vec<(String, String)>), String> {
        let mut map = object(serde_json::to_value(profile))?;
        let secrets = split_json(&mut map, &|path: &str| tunnel_profile_account(id, path));
        let blanked = serde_json::from_value(Value::Object(map)).map_err(|_| REBUILD_FAILED.to_string())?;
        Ok((blanked, secrets))
    };
    split().unwrap_or_else(|_| {
        let mut blanked = profile.clone();
        blanked.scrub_secrets();
        (blanked, Vec::new())
    })
}

/// Fills a tunnel profile's blank secret fields and placeholders from `store`;
/// returns the accounts of placeholders with no item (see `hydrate_connection`).
pub fn hydrate_tunnel_profile(
    profile: &mut TransportLayerConfig,
    store: &dyn SecretStore,
) -> Result<Vec<String>, String> {
    let id = profile.id().to_string();
    let mut map = object(serde_json::to_value(&*profile))?;
    let missing = hydrate_json(&mut map, &|path: &str| tunnel_profile_account(&id, path), &|_| false, store)?;
    *profile = serde_json::from_value(Value::Object(map)).map_err(|_| REBUILD_FAILED.to_string())?;
    Ok(missing)
}

/// Every account a save of this tunnel profile can leave in the store: what `split_tunnel_profile`
/// emits, the blank slots hydrate would read from the blanked copy, and the three fixed secret
/// fields (`password`, `key_passphrase`, `token`), so a save can delete an item whose field the user
/// cleared or whose profile was deleted. Names only, never values.
pub fn tunnel_profile_accounts(profile: &TransportLayerConfig) -> Vec<String> {
    let id = profile.id();
    let (mut blanked, secrets) = split_tunnel_profile(profile);
    let mut accounts: BTreeSet<String> = secrets.into_iter().map(|(account, _)| account).collect();
    accounts.extend(["password", "key_passphrase", "token"].iter().map(|path| tunnel_profile_account(id, path)));
    let recorder = Recorder::default();
    let _ = hydrate_tunnel_profile(&mut blanked, &recorder);
    accounts.extend(recorder.accounts.into_inner().unwrap_or_default());
    accounts.into_iter().collect()
}

/// serde errors can quote the offending value, which may be a secret, so they
/// are replaced by fixed text.
const SERIALIZE_FAILED: &str = "secret split: the config could not be serialized";
const REBUILD_FAILED: &str = "secret split: the config could not be rebuilt from JSON";

fn object(value: Result<Value, serde_json::Error>) -> Result<Map<String, Value>, String> {
    match value.map_err(|_| SERIALIZE_FAILED.to_string())? {
        Value::Object(map) => Ok(map),
        _ => Err("secret split: the config is not a JSON object".into()),
    }
}

/// `config` as JSON without `redis_key_grouping`: it holds no secret, and its
/// deserializer validates, so it is carried over as is.
fn connection_map(config: &ConnectionConfig) -> Result<Map<String, Value>, String> {
    let mut map = object(serde_json::to_value(config))?;
    map.remove("redis_key_grouping");
    Ok(map)
}

fn connection_from_map(map: Map<String, Value>, original: &ConnectionConfig) -> Result<ConnectionConfig, String> {
    let mut config: ConnectionConfig =
        serde_json::from_value(Value::Object(map)).map_err(|_| REBUILD_FAILED.to_string())?;
    config.redis_key_grouping = original.redis_key_grouping.clone();
    Ok(config)
}

/// dbx-core's own sanitizer fields, for the unreachable fallback.
fn blank_known_fields(config: &ConnectionConfig) -> ConnectionConfig {
    let mut blanked = config.clone();
    blanked.password.clear();
    blanked.redis_sentinel_password.clear();
    blanked.connection_string = None;
    blanked.init_script = None;
    blanked.external_config = None;
    blanked.transport_layers.iter_mut().for_each(TransportLayerConfig::scrub_secrets);
    blanked
}

/// Records the accounts hydrate asks for; holds nothing.
#[derive(Default)]
struct Recorder {
    accounts: Mutex<Vec<String>>,
}

impl SecretSink for Recorder {
    fn store(&mut self, _account: &str, _secret: &str) -> Result<(), String> {
        Ok(())
    }
}

impl SecretStore for Recorder {
    fn load(&self, account: &str) -> Result<Option<String>, String> {
        if let Ok(mut accounts) = self.accounts.lock() {
            accounts.push(account.to_string());
        }
        Ok(None)
    }

    fn delete(&mut self, _account: &str) -> Result<(), String> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Connection JSON (shared with the importer)
// ---------------------------------------------------------------------------

/// Who owns a connection's top-level secrets (`password`, transport layer
/// secrets, `redis_sentinel_password`, `connection_string`, `init_script`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TopLevel {
    /// The importer: dbx-core's `load_connections` overwrites them from
    /// `connection_secrets`, so an inline copy is stale: blanked and counted.
    Stale,
    /// A GPUI save: the config is the truth; they move under their dbx-core keys.
    Live,
}

#[derive(Default)]
pub(crate) struct JsonSplit {
    pub secrets: Vec<(String, String)>,
    /// Stale inline copies blanked without being moved.
    pub discarded: usize,
}

impl JsonSplit {
    fn settle(&mut self, id: &str, value: Option<String>, key: Option<&str>) {
        match (value, key) {
            (Some(value), Some(key)) => self.secrets.push((connection_account(id, key), value)),
            (Some(_), None) => self.discarded += 1,
            (None, _) => {}
        }
    }
}

const LAYER_SECRET_FIELDS: [&str; 3] = ["password", "key_passphrase", "token"];

/// Splits one connection's `config_json` in place, by Keychain account
/// `connection:<id>:...`.
pub(crate) fn split_connection_json(id: &str, config: &mut Map<String, Value>, top: TopLevel) -> JsonSplit {
    let mut out = JsonSplit::default();
    let live = top == TopLevel::Live;
    let live_key = |key: &'static str| live.then_some(key);
    let save_password = config.get("save_password").and_then(Value::as_bool).unwrap_or(true);
    let db_type = config.get("db_type").cloned().and_then(|value| serde_json::from_value::<DatabaseType>(value).ok());

    let blank = || Value::String(String::new());
    out.settle(id, take_string(config, "password", blank()), (live && save_password).then_some(MAIN_PASSWORD_KEY));
    out.settle(id, take_string(config, "redis_sentinel_password", blank()), live_key(REDIS_SENTINEL_PASSWORD_KEY));
    // Pre-transport-layer fields; a ConnectionConfig never serializes them.
    for field in ["ssh_password", "ssh_key_passphrase", "proxy_password"] {
        out.settle(id, take_string(config, field, blank()), None);
    }
    out.settle(id, take_string(config, "connection_string", Value::Null), live_key(CONNECTION_STRING_KEY));
    out.settle(id, take_string(config, "init_script", Value::Null), live_key(INIT_SCRIPT_KEY));
    for list in ["transport_layers", "ssh_tunnels"] {
        let Some(Value::Array(layers)) = config.get_mut(list) else {
            continue;
        };
        for (index, layer) in layers.iter_mut().enumerate() {
            let Some(layer) = layer.as_object_mut() else {
                continue;
            };
            for field in LAYER_SECRET_FIELDS {
                let key =
                    if live && list == "transport_layers" { transport_layer_key(index, layer, field) } else { None };
                out.settle(id, take_string(layer, field, blank()), key.as_deref());
            }
        }
    }

    if let Some(Value::Object(external)) = config.get_mut("external_config") {
        external_secrets(id, db_type, save_password, top, external, &mut out);
        if let Some(Value::Object(properties)) = external.get_mut("extra").and_then(|extra| extra.get_mut("properties"))
        {
            client_properties(id, properties, &mut out);
        }
    }
    // Everything else dbx-core reads straight from `config_json` (e.g. MQ
    // `extra.secretKey` / `extra.saslPassword` / `extra.password`), and free text.
    out.secrets.extend(split_json(config, &|path: &str| connection_account(id, path)));
    out
}

/// The reverse of `split_connection_json(.., TopLevel::Live)`; returns the
/// accounts of placeholders with no item.
pub(crate) fn hydrate_connection_json(
    id: &str,
    config: &mut Map<String, Value>,
    store: &dyn SecretStore,
) -> Result<Vec<String>, String> {
    // Placeholders and whole fields first, so a restored value is never scanned.
    let missing = hydrate_json(config, &|path: &str| connection_account(id, path), &connection_owned_path, store)?;
    let save_password = config.get("save_password").and_then(Value::as_bool).unwrap_or(true);

    let fill = |object: &mut Map<String, Value>, field: &str, account: String| -> Result<(), String> {
        if is_blank(object.get(field)) {
            if let Some(secret) = store.load(&account)? {
                object.insert(field.to_string(), Value::String(secret));
            }
        }
        Ok(())
    };
    if save_password {
        fill(config, "password", connection_account(id, MAIN_PASSWORD_KEY))?;
    }
    for (field, key) in [
        ("redis_sentinel_password", REDIS_SENTINEL_PASSWORD_KEY),
        ("connection_string", CONNECTION_STRING_KEY),
        ("init_script", INIT_SCRIPT_KEY),
    ] {
        fill(config, field, connection_account(id, key))?;
    }
    if let Some(Value::Array(layers)) = config.get_mut("transport_layers") {
        for (index, layer) in layers.iter_mut().enumerate() {
            let Some(layer) = layer.as_object_mut() else {
                continue;
            };
            for field in LAYER_SECRET_FIELDS {
                if let Some(key) = transport_layer_key(index, layer, field) {
                    fill(layer, field, connection_account(id, &key))?;
                }
            }
        }
    }

    let db_type = config.get("db_type").cloned().and_then(|value| serde_json::from_value::<DatabaseType>(value).ok());
    let Some(Value::Object(external)) = config.get_mut("external_config") else {
        return Ok(missing);
    };
    for (object, fields) in EXTERNAL_SECRET_FIELDS {
        let Some(Value::Object(map)) = external.get_mut(object) else {
            continue;
        };
        let kind = map.get("kind").and_then(Value::as_str).map(str::to_string);
        for &field in fields {
            if map.get(field).and_then(Value::as_str) != Some("") {
                continue;
            }
            if let Some(account) = external_fate(db_type, save_password, object, kind.as_deref(), field)
                .and_then(|fate| fate.account(id, object, field, TopLevel::Live))
            {
                fill(map, field, account)?;
            }
        }
    }
    if let Some(Value::Object(properties)) = external.get_mut("extra").and_then(|extra| extra.get_mut("properties")) {
        let keys: Vec<String> = properties.keys().filter(|key| is_client_secret_key(key)).cloned().collect();
        for key in keys {
            if properties.get(&key).and_then(Value::as_str) == Some("") {
                fill(properties, &key, client_property_account(id, &key))?;
            }
        }
    }
    Ok(missing)
}

fn is_blank(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => text.is_empty(),
        _ => false,
    }
}

/// Paths whose whole-field secret has a dedicated account (top-level and
/// transport-layer fields, the external-config table), so the generic sweep
/// never reads `connection:<id>:<path>` for them (and never restores a
/// `password` when `save_password` is false).
fn connection_owned_path(path: &str) -> bool {
    if matches!(path, "password" | "redis_sentinel_password" | "ssh_password" | "ssh_key_passphrase" | "proxy_password")
    {
        return true;
    }
    for list in ["transport_layers[", "ssh_tunnels["] {
        if let Some((_, field)) = path.strip_prefix(list).and_then(|rest| rest.split_once("].")) {
            return LAYER_SECRET_FIELDS.contains(&field);
        }
    }
    path.strip_prefix("external_config.").and_then(|rest| rest.split_once('.')).is_some_and(|(object, field)| {
        EXTERNAL_SECRET_FIELDS.iter().any(|(name, fields)| *name == object && fields.contains(&field))
    })
}

/// dbx-core's `transport_layers.<segment>.<secret>` key for `field` of a layer
/// (`connection_secrets::transport_layer_*_key`; the segment is the trimmed
/// layer id, or the index when the id is blank).
fn transport_layer_key(index: usize, layer: &Map<String, Value>, field: &str) -> Option<String> {
    let secret = match (layer.get("type").and_then(Value::as_str)?, field) {
        ("ssh", "password") => "ssh_password",
        ("ssh", "key_passphrase") => "ssh_key_passphrase",
        ("proxy", "password") => "proxy_password",
        ("http_tunnel", "token") => "http_tunnel_token",
        _ => return None,
    };
    let id = layer.get("id").and_then(Value::as_str).map_or("", str::trim);
    let segment = if id.is_empty() { index.to_string() } else { id.to_string() };
    Some(format!("{TRANSPORT_LAYER_SECRET_PREFIX}{segment}.{secret}"))
}

/// Clears a non-empty string field; returns the old value.
fn take_string(object: &mut Map<String, Value>, field: &str, replacement: Value) -> Option<String> {
    let value = object.get(field).and_then(Value::as_str).filter(|text| !text.is_empty())?.to_string();
    object.insert(field.to_string(), replacement);
    Some(value)
}

/// What happens to one inline secret field under `external_config`.
enum Fate {
    /// dbx-core reads it (`hydrate_*`, or MQTT, which its storage never moves):
    /// moved under this dbx-core secret key.
    Live(&'static str),
    /// dbx-core ignores it for this type and auth kind (a field of an
    /// unselected auth kind). The importer blanks and counts it; a GPUI save
    /// keeps it under `external_config.<object>.<field>`, so the round trip is
    /// exact and switching the kind back restores it.
    Inactive,
    /// A live Nacos password while `save_password` is false: dbx-core wipes it,
    /// so it is blanked and never stored.
    Dropped,
    /// A type dbx-core does not scrub: moved under `external_config.<object>.<field>`.
    Unknown,
}

impl Fate {
    fn account(&self, id: &str, object: &str, field: &str, top: TopLevel) -> Option<String> {
        let by_path = || connection_account(id, &format!("external_config.{object}.{field}"));
        match self {
            Fate::Live(key) => Some(connection_account(id, key)),
            Fate::Inactive if top == TopLevel::Live => Some(by_path()),
            Fate::Inactive | Fate::Dropped => None,
            Fate::Unknown => Some(by_path()),
        }
    }
}

/// Inline secret fields under `external_config`, per object.
const EXTERNAL_SECRET_FIELDS: [(&str, &[&str]); 4] = [
    ("auth", &["token", "password", "value", "clientSecret"]),
    ("tokenSigning", &["key"]),
    ("rnacosConsoleAuth", &["password"]),
    ("tls", &["truststore_password", "keystore_password"]),
];

/// For the types dbx-core handles, the field its `hydrate_*` reads is live and
/// the rest are inactive; for any other type every field is moved (lossless).
/// Like dbx-core (`storage.rs` `persist_nacos_auth_secrets_in_tx`,
/// `hydrate_nacos_auth_secret`), the live Nacos passwords follow
/// `save_password`; MQ, MQTT and Cassandra secrets do not. `None` when the
/// field is not a secret here.
fn external_fate(
    db_type: Option<DatabaseType>,
    save_password: bool,
    object: &str,
    kind: Option<&str>,
    field: &str,
) -> Option<Fate> {
    use DatabaseType::{Cassandra, MessageQueue, Mqtt, Nacos};
    let handled = matches!(db_type, Some(MessageQueue | Nacos | Mqtt | Cassandra));
    // `value` is a secret only as the MQ api-key auth value.
    if field == "value" && !(db_type == Some(MessageQueue) || !handled) {
        return None;
    }
    let nacos = |key| if save_password { Fate::Live(key) } else { Fate::Dropped };
    Some(match (db_type, object, kind, field) {
        (Some(MessageQueue), "auth", Some("token"), "token") => Fate::Live(MQ_AUTH_TOKEN_KEY),
        (Some(MessageQueue), "auth", Some("basic"), "password") => Fate::Live(MQ_AUTH_PASSWORD_KEY),
        (Some(MessageQueue), "auth", Some("apiKey" | "api_key" | "apikey"), "value") => {
            Fate::Live(MQ_AUTH_API_KEY_VALUE_KEY)
        }
        (Some(MessageQueue), "auth", Some("oauth2"), "clientSecret") => Fate::Live(MQ_AUTH_CLIENT_SECRET_KEY),
        (Some(MessageQueue), "tokenSigning", _, "key") => Fate::Live(MQ_TOKEN_SIGNING_KEY),
        (Some(Nacos), "auth", Some("usernamePassword"), "password") => nacos(NACOS_AUTH_PASSWORD_KEY),
        (Some(Nacos), "rnacosConsoleAuth", Some("usernamePassword"), "password") => {
            nacos(NACOS_RNACOS_CONSOLE_PASSWORD_KEY)
        }
        (Some(Mqtt), "auth", _, "password") => Fate::Live(MQTT_AUTH_PASSWORD_KEY),
        (Some(Cassandra), "tls", _, "truststore_password") => Fate::Live(CASSANDRA_TRUSTSTORE_PASSWORD_KEY),
        (Some(Cassandra), "tls", _, "keystore_password") => Fate::Live(CASSANDRA_KEYSTORE_PASSWORD_KEY),
        _ if handled => Fate::Inactive,
        _ => Fate::Unknown,
    })
}

fn external_secrets(
    id: &str,
    db_type: Option<DatabaseType>,
    save_password: bool,
    top: TopLevel,
    external: &mut Map<String, Value>,
    out: &mut JsonSplit,
) {
    for (object, fields) in EXTERNAL_SECRET_FIELDS {
        let Some(Value::Object(map)) = external.get_mut(object) else {
            continue;
        };
        let kind = map.get("kind").and_then(Value::as_str).map(str::to_string);
        for &field in fields {
            let Some(fate) = external_fate(db_type, save_password, object, kind.as_deref(), field) else {
                continue;
            };
            let Some(value) = take_string(map, field, Value::String(String::new())) else {
                continue;
            };
            match fate.account(id, object, field, top) {
                Some(account) => out.secrets.push((account, value)),
                None => out.discarded += 1,
            }
        }
    }
}

/// `*jaas.config` and `*user.info` client properties.
fn is_client_secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.ends_with("jaas.config") || lower.ends_with("user.info")
}

fn client_property_account(id: &str, key: &str) -> String {
    connection_account(id, &format!("external_config.extra.properties.{key}"))
}

/// Kafka/RabbitMQ `extra.properties` go to the Java agent as is
/// (`mq/adapters/kafka.rs`, `rabbitmq.rs`). Besides secret-named keys (the
/// sweep), a JAAS config with any secret option (`password=`, `clientSecret=`,
/// ...) and Kafka `basic.auth.user.info` (`user:password`) are secrets; they
/// move whole.
fn client_properties(id: &str, properties: &mut Map<String, Value>, out: &mut JsonSplit) {
    for (key, value) in properties.iter_mut() {
        let Value::String(text) = value else { continue };
        let lower = key.to_ascii_lowercase();
        let secret = (lower.ends_with("jaas.config") && jaas_has_secret(text)) || lower.ends_with("user.info");
        if secret && !text.is_empty() {
            out.secrets.push((client_property_account(id, key), std::mem::take(text)));
        }
    }
}

/// JAAS options (`name=value`, `name="value"`, spaces around `=` allowed):
/// true when any option name is secret (`password`, `clientSecret`, ...).
pub(crate) fn jaas_has_secret(text: &str) -> bool {
    let mut compact = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '=' {
            while compact.ends_with(char::is_whitespace) {
                compact.pop();
            }
        }
        if c.is_whitespace() && compact.ends_with('=') {
            continue;
        }
        compact.push(c);
    }
    compact
        .split(|c: char| c.is_whitespace() || c == ';')
        .filter_map(|token| token.split_once('='))
        .any(|(name, _)| is_secret_name(name))
}

// ---------------------------------------------------------------------------
// Generic JSON sweep
// ---------------------------------------------------------------------------

/// A field name that holds a secret: contains password / passwd / secret /
/// passphrase / credential, or is a token / API key / private key. Names ending
/// in `path` (file locations) are not secrets.
pub fn is_secret_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with("path") {
        return false;
    }
    let normalized: String = lower.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    ["password", "passwd", "secret", "passphrase", "credential"].iter().any(|word| normalized.contains(word))
        || matches!(
            normalized.as_str(),
            "token"
                | "accesstoken"
                | "refreshtoken"
                | "sessiontoken"
                | "authtoken"
                | "bearertoken"
                | "apitoken"
                | "apikey"
                | "privatekey"
                | "accesskeysecret"
                // dbx-core `backend_error.rs` `sensitive_key_name` (the secret ones).
                | "pwd"
                | "auth"
                | "authorization"
                | "jwt"
                | "cookie"
        )
}

fn normalized_name(name: &str) -> String {
    name.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect()
}

/// What a walk does with the two kinds of secret slot.
trait Visit {
    /// A value under a secret-named key: a string, number, `null`, or an array
    /// of strings/numbers.
    fn whole(&mut self, path: &str, value: &mut Value);
    /// Any other string; `key` is the nearest object key.
    fn text(&mut self, key: &str, path: &str, text: &mut String);
}

/// Paths join keys with `.` and array items with `[i]`
/// (`external_config.extra.secretKey`). An object or a non-scalar array under a
/// secret-named key (an `auth` object) is walked into.
fn walk(value: &mut Value, path: &str, key: &str, visit: &mut dyn Visit) {
    match value {
        Value::Object(map) => {
            for (child_key, child) in map.iter_mut() {
                let child_path = if path.is_empty() { child_key.clone() } else { format!("{path}.{child_key}") };
                let slot = is_secret_name(child_key)
                    && match child {
                        Value::String(_) | Value::Number(_) | Value::Null => true,
                        Value::Array(items) => items.iter().all(|item| item.is_string() || item.is_number()),
                        _ => false,
                    };
                if slot {
                    visit.whole(&child_path, child);
                } else if let Value::String(text) = child {
                    visit.text(child_key, &child_path, text);
                } else {
                    walk(child, &child_path, child_key, visit);
                }
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter_mut().enumerate() {
                let child_path = format!("{path}[{index}]");
                match child {
                    Value::String(text) => visit.text(key, &child_path, text),
                    _ => walk(child, &child_path, key, visit),
                }
            }
        }
        _ => {}
    }
}

fn walk_map(map: &mut Map<String, Value>, visit: &mut dyn Visit) {
    let mut root = Value::Object(std::mem::take(map));
    walk(&mut root, "", "", visit);
    if let Value::Object(walked) = root {
        *map = walked;
    }
}

/// Moves every secret below `map` to `account(<json path>)`, at any depth.
/// Under a secret-named key a non-empty string, a number, or a non-empty array
/// of strings/numbers moves whole (the number becomes `null`, the array `[]`).
/// In every other string only the secret part moves (`split_text`), as
/// `account(<json path>#<suffix>)`.
pub(crate) fn split_json(map: &mut Map<String, Value>, account: &dyn Fn(&str) -> String) -> Vec<(String, String)> {
    struct Split<'a> {
        account: &'a dyn Fn(&str) -> String,
        secrets: Vec<(String, String)>,
    }
    impl Visit for Split<'_> {
        fn whole(&mut self, path: &str, value: &mut Value) {
            let moved = match value {
                Value::String(text) if !text.is_empty() => Some(std::mem::take(text)),
                Value::Number(number) => {
                    let text = number.to_string();
                    *value = Value::Null;
                    Some(text)
                }
                Value::Array(items) if !items.is_empty() => Some(Value::Array(std::mem::take(items)).to_string()),
                _ => None,
            };
            if let Some(secret) = moved {
                self.secrets.push(((self.account)(path), secret));
            }
        }

        fn text(&mut self, key: &str, path: &str, text: &mut String) {
            if let Some((rebuilt, found)) = split_text(key, text) {
                *text = rebuilt;
                for (suffix, value) in found {
                    self.secrets.push(((self.account)(&format!("{path}#{suffix}")), value));
                }
            }
        }
    }
    let mut split = Split { account, secrets: Vec::new() };
    walk_map(map, &mut split);
    split.secrets
}

/// The reverse of `split_json`: each blank slot under a secret-named key
/// (`""`, `null`, `[]`) whose path is not `owned` is loaded from
/// `account(<path>)` (a number or array is parsed back from its JSON text), and
/// each placeholder in a string is replaced by `account(<path>#<suffix>)`.
/// Returns the accounts of placeholders with no item (left in place).
pub(crate) fn hydrate_json(
    map: &mut Map<String, Value>,
    account: &dyn Fn(&str) -> String,
    owned: &dyn Fn(&str) -> bool,
    store: &dyn SecretStore,
) -> Result<Vec<String>, String> {
    struct Hydrate<'a> {
        account: &'a dyn Fn(&str) -> String,
        owned: &'a dyn Fn(&str) -> bool,
        store: &'a dyn SecretStore,
        missing: Vec<String>,
        error: Option<String>,
    }
    impl Visit for Hydrate<'_> {
        fn whole(&mut self, path: &str, value: &mut Value) {
            let blank = match value {
                Value::String(text) => text.is_empty(),
                Value::Array(items) => items.is_empty(),
                Value::Null => true,
                _ => false,
            };
            if self.error.is_some() || !blank || (self.owned)(path) {
                return;
            }
            match self.store.load(&(self.account)(path)) {
                Ok(Some(secret)) if value.is_string() => *value = Value::String(secret),
                Ok(Some(secret)) => *value = serde_json::from_str(&secret).unwrap_or(Value::String(secret)),
                Ok(None) => {}
                Err(error) => self.error = Some(error),
            }
        }

        fn text(&mut self, _key: &str, path: &str, text: &mut String) {
            if self.error.is_some() || !text.contains(PLACEHOLDER_OPEN) {
                return;
            }
            let account = self.account;
            let account = |suffix: &str| account(&format!("{path}#{suffix}"));
            if let Err(error) = hydrate_text(text, &account, self.store, &mut self.missing) {
                self.error = Some(error);
            }
        }
    }
    let mut hydrate = Hydrate { account, owned, store, missing: Vec::new(), error: None };
    walk_map(map, &mut hydrate);
    match hydrate.error {
        Some(error) => Err(error),
        None => Ok(hydrate.missing),
    }
}

// ---------------------------------------------------------------------------
// Free text
// ---------------------------------------------------------------------------

/// Start of the placeholder that stands for a secret part of free text:
/// `$dbx-secret(<suffix>)`. `<suffix>` is the account suffix after `#`, with
/// every byte outside `[A-Za-z0-9._[]-]` written as `~XX` (hex), so the
/// placeholder never contains a separator any scanner splits on.
pub const PLACEHOLDER_OPEN: &str = "$dbx-secret(";
const PLACEHOLDER_CLOSE: char = ')';

fn is_placeholder_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'[' | b']')
}

pub(crate) fn placeholder(suffix: &str) -> String {
    let mut out = String::from(PLACEHOLDER_OPEN);
    for byte in suffix.bytes() {
        if is_placeholder_byte(byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("~{byte:02X}"));
        }
    }
    out.push(PLACEHOLDER_CLOSE);
    out
}

fn decode_suffix(body: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(body.len());
    let mut iter = body.bytes();
    while let Some(byte) = iter.next() {
        match byte {
            b'~' => {
                let hex = [iter.next()?, iter.next()?];
                bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
            }
            byte if is_placeholder_byte(byte) => bytes.push(byte),
            _ => return None,
        }
    }
    String::from_utf8(bytes).ok()
}

/// A value that is already a placeholder (bare or double-quoted): never moved again.
fn is_placeholder(value: &str) -> bool {
    let value = value.strip_prefix('"').and_then(|inner| inner.strip_suffix('"')).unwrap_or(value);
    value
        .strip_prefix(PLACEHOLDER_OPEN)
        .and_then(|rest| rest.strip_suffix(PLACEHOLDER_CLOSE))
        .is_some_and(|body| decode_suffix(body).is_some())
}

/// The next placeholder in `text` at or after `from`: `(start, end of ')',
/// decoded suffix)`. A `$dbx-secret(` whose body does not decode is skipped.
fn next_placeholder(text: &str, mut from: usize) -> Option<(usize, usize, String)> {
    loop {
        let start = from + text.get(from..)?.find(PLACEHOLDER_OPEN)?;
        let body = start + PLACEHOLDER_OPEN.len();
        let end = body + text[body..].find(PLACEHOLDER_CLOSE)?;
        match decode_suffix(&text[body..end]) {
            Some(suffix) => return Some((start, end, suffix)),
            None => from = body,
        }
    }
}

/// Replaces each placeholder in `text` with `store.load(account(suffix))`, in
/// one pass: a restored value is never scanned. A placeholder with no item stays
/// as is (the driver gets a wrong value, nothing leaks, and the next save keeps
/// it) and its account is added to `missing`.
fn hydrate_text(
    text: &mut String,
    account: &dyn Fn(&str) -> String,
    store: &dyn SecretStore,
    missing: &mut Vec<String>,
) -> Result<(), String> {
    let mut from = 0;
    while let Some((start, end, suffix)) = next_placeholder(text, from) {
        let account = account(&suffix);
        match store.load(&account)? {
            Some(secret) => {
                text.replace_range(start..=end, &secret);
                from = start + secret.len();
            }
            None => {
                missing.push(account);
                from = end + 1;
            }
        }
    }
    Ok(())
}

/// The secret parts found in one string, in order; each gets a suffix unique in
/// that string (`password`, then `password[1]`, ...).
#[derive(Default)]
struct Found {
    items: Vec<(String, String)>,
}

impl Found {
    /// Records `value` under `name`; returns its placeholder.
    fn take(&mut self, name: &str, value: String) -> String {
        let value = self.absorb(value);
        let suffix = (0usize..)
            .map(|n| if n == 0 { name.to_string() } else { format!("{name}[{n}]") })
            .find(|candidate| !self.items.iter().any(|(used, _)| used == candidate))
            .expect("an unused suffix");
        let marker = placeholder(&suffix);
        self.items.push((suffix, value));
        marker
    }

    /// A later scan can take a value that spans a part an earlier scan already
    /// cut (`foo;token=a password=x`: the option scan cuts `x`, then the JDBC
    /// property `token` spans it). That earlier part goes back into the value
    /// and its item is dropped, so no stored secret holds a placeholder and
    /// hydrate needs one pass only.
    fn absorb(&mut self, mut value: String) -> String {
        let mut from = 0;
        while let Some((start, end, suffix)) = next_placeholder(&value, from) {
            match self.items.iter().position(|(used, _)| *used == suffix) {
                Some(index) => {
                    let (_, secret) = self.items.remove(index);
                    value.replace_range(start..=end, &secret);
                    from = start + secret.len();
                }
                None => from = end + 1,
            }
        }
        value
    }
}

/// The secret parts of a free-text string under `key`, each replaced by its
/// placeholder; `(text, [(suffix, value)])`, or `None` when there is none:
/// - `url_params` (`a=1&password=x;pwd=y`): each secret-named parameter's value
///   (`#password`), the `name=` stays;
/// - each whitespace-separated `name=value` option such as
///   `-Djavax.net.ssl.keyStorePassword=x` (`agent_java_options` items,
///   `a=b password=c`): the value (`#javax.net.ssl.keyStorePassword`); the
///   quotes of a double-quoted value stay around the placeholder;
/// - JDBC driver properties `;name=value` after the authority, with or without
///   `?` (`jdbc:sqlserver://h;password=x`, `jdbc:odbc:DSN;PWD=x`), in any
///   URL-like string (`://`, `jdbc:`, or a host/URL-like key): the value (`#PWD`);
/// - a URL with `user:pass@` userinfo: the password (`#password`), the user
///   stays (a user-only userinfo is not a secret). Without a scheme only for
///   host/URL-like keys (`host`, `url`, `adminUrl`, `endpoint`, `serverAddr`,
///   ...); secret query parameters of a URL are treated like `url_params`.
pub(crate) fn split_text(key: &str, text: &str) -> Option<(String, Vec<(String, String)>)> {
    let mut found = Found::default();
    let key = normalized_name(key);
    let url_like = ["host", "url", "uri", "endpoint", "addr", "server", "dsn"].iter().any(|hint| key.contains(hint));
    let mut text = if key == "urlparams" {
        scrub_params(text, &mut found)
    } else {
        let options = scrub_options(text, &mut found);
        if url_like || options.contains("://") || options.to_ascii_lowercase().contains("jdbc:") {
            scrub_url_properties(&options, &mut found)
        } else {
            options
        }
    };
    if let Some(range) = userinfo_password(&text, url_like) {
        let value = text[range.clone()].to_string();
        if !is_placeholder(&value) {
            let marker = found.take("password", value);
            text.replace_range(range, &marker);
        }
    }
    if text.contains("://") {
        if let Some(query_start) = text.find('?') {
            let query_end = text[query_start..].find('#').map_or(text.len(), |end| query_start + end);
            let query = scrub_params(&text[query_start + 1..query_end], &mut found);
            text = format!("{}{query}{}", &text[..=query_start], &text[query_end..]);
        }
    }
    (!found.items.is_empty()).then_some((text, found.items))
}

/// Replaces the value of each secret-named `name=value` pair separated by `&`
/// or `;`, keeping every separator and the `name=`.
fn scrub_params(text: &str, found: &mut Found) -> String {
    let mut rebuilt = String::with_capacity(text.len());
    let mut start = 0;
    let separators = text.char_indices().filter(|(_, c)| matches!(c, '&' | ';'));
    for (end, separator) in separators.chain([(text.len(), '&')]) {
        let segment = &text[start..end];
        match segment.split_once('=') {
            Some((name, value))
                if !value.is_empty()
                    && !is_placeholder(value)
                    && is_secret_name(name.trim().trim_start_matches('?')) =>
            {
                let marker = found.take(name.trim().trim_start_matches('?'), value.to_string());
                rebuilt.push_str(name);
                rebuilt.push('=');
                rebuilt.push_str(&marker);
            }
            _ => rebuilt.push_str(segment),
        }
        if end < text.len() {
            rebuilt.push(separator);
            start = end + 1;
        }
    }
    rebuilt
}

/// A single `name=value` (or `-Dname=value`, `--name=value`) option whose
/// name is secret: `(name=, name, value)`.
fn scrub_option(text: &str) -> Option<(String, String, String)> {
    let (lhs, value) = text.split_once('=')?;
    let name = lhs.strip_prefix("-D").unwrap_or_else(|| lhs.trim_start_matches('-'));
    (is_plain_name(name) && !value.is_empty() && is_secret_name(name))
        .then(|| (format!("{lhs}="), name.to_string(), value.to_string()))
}

/// `[A-Za-z0-9._-]+`: an option or driver-property name, never a URL or a sentence.
fn is_plain_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Every whitespace-separated `name=value` option in `text` (`a=b password=c`,
/// `-Xmx1g -Dtoken="s 3"`) whose name is secret gets a placeholder value
/// (`scrub_option`); the whitespace and each `name=` stay. A double-quoted
/// value may contain whitespace; the quotes stay, the secret is what they hold.
fn scrub_options(text: &str, found: &mut Found) -> String {
    let mut rebuilt = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let token_start = rest.len() - rest.trim_start().len();
        rebuilt.push_str(&rest[..token_start]);
        rest = &rest[token_start..];
        let mut quoted = false;
        let token_end = rest
            .char_indices()
            .find(|&(_, c)| {
                quoted ^= c == '"';
                c.is_whitespace() && !quoted
            })
            .map_or(rest.len(), |(index, _)| index);
        let token = &rest[..token_end];
        match scrub_option(token) {
            Some((kept, name, value)) if !is_placeholder(&value) => {
                let inner = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'));
                let marker = found.take(&name, inner.unwrap_or(&value).to_string());
                rebuilt.push_str(&kept);
                match inner {
                    Some(_) => rebuilt.push_str(&format!("\"{marker}\"")),
                    None => rebuilt.push_str(&marker),
                }
            }
            _ => rebuilt.push_str(token),
        }
        rest = &rest[token_end..];
    }
    rebuilt
}

/// JDBC-style driver properties: the `;`-separated `name=value` segments after
/// the first `;` past the scheme (`jdbc:sqlserver://h:1433;password=x;user=sa`,
/// `jdbc:odbc:DSN;PWD=x`, `jdbc:dremio:direct=h:31010;password=x`), with or
/// without a `?`. Each secret-named value is replaced, the `name=` and every
/// `;` stay. A `{...}` value (SQL Server's escape for `;`) is one value.
fn scrub_url_properties(text: &str, found: &mut Found) -> String {
    let start = text.find("://").map_or(0, |index| index + 3);
    let Some(first) = text[start..].find(';').map(|index| start + index) else {
        return text.to_string();
    };
    let mut rebuilt = text[..=first].to_string();
    let mut depth = 0usize;
    let mut segment_start = first + 1;
    let ends = text[first + 1..].char_indices().filter_map(|(index, c)| {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ';' if depth == 0 => return Some(first + 1 + index),
            _ => {}
        }
        None
    });
    for end in ends.chain([text.len()]) {
        let segment = &text[segment_start..end];
        match segment.split_once('=') {
            Some((name, value))
                if !value.is_empty()
                    && !is_placeholder(value)
                    && is_plain_name(name.trim())
                    && is_secret_name(name.trim()) =>
            {
                let marker = found.take(name.trim(), value.to_string());
                rebuilt.push_str(name);
                rebuilt.push('=');
                rebuilt.push_str(&marker);
            }
            _ => rebuilt.push_str(segment),
        }
        if end < text.len() {
            rebuilt.push(';');
            segment_start = end + 1;
        }
    }
    rebuilt
}

/// `user:pass@` (or `user@`) in a URL's authority.
pub(crate) fn url_has_credentials(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().is_some_and(|authority| authority.contains('@'))
}

/// The byte range of the password in `user:pass@` userinfo. A user-only
/// userinfo has none. `schemeless` also accepts `user:pass@host`.
fn userinfo_password(text: &str, schemeless: bool) -> Option<Range<usize>> {
    if !url_has_credentials(text) {
        return None;
    }
    let start = match text.find("://") {
        Some(index) => index + 3,
        None if schemeless => 0,
        None => return None,
    };
    let rest = &text[start..];
    let mut authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    // JDBC driver properties (`h:1433;user=a@corp`) are not userinfo; a `;`
    // inside a password (`u:pa;ss@h`) is not followed by `name=`.
    if let Some(semi) = authority.find(';') {
        if authority[semi + 1..].split(';').next().is_some_and(|segment| segment.contains('=')) {
            authority = &authority[..semi];
        }
    }
    let at = authority.rfind('@')?;
    // A user-only userinfo (`ssh://git@host`, `mongodb://admin@host`) is not a secret.
    let colon = authority[..at].find(':')?;
    (colon + 1 < at).then_some(start + colon + 1..start + at)
}

/// Removes URL userinfo credentials: `(rebuilt, "password", pass)` for
/// `user:pass@` (the user stays, `:pass` goes). A user-only userinfo is left
/// alone. `schemeless` also accepts `user:pass@host`.
pub(crate) fn strip_url_userinfo(text: &str, schemeless: bool) -> Option<(String, &'static str, String)> {
    let range = userinfo_password(text, schemeless)?;
    Some((format!("{}{}", &text[..range.start - 1], &text[range.end..]), "password", text[range].to_string()))
}

// ---------------------------------------------------------------------------
// Scrubbing free text (error messages kept in history)
// ---------------------------------------------------------------------------

/// The replacement of a scrubbed secret.
pub const SCRUBBED: &str = "***";

/// Secrets shorter than this are replaced only as whole tokens, so a one- or two-character
/// password does not garble the message.
const SUBSTRING_SCRUB_MIN_CHARS: usize = 4;

/// Every secret value of `config`: what [`split_connection`] vaults (the connection string, the
/// init script, transport-layer and external-config secrets, secret URL params ...), plus the
/// live `password` and Redis sentinel password, which a `save_password = false` connection holds
/// only in memory and `split_connection` therefore drops.
pub fn connection_secret_values(config: &ConnectionConfig) -> Vec<String> {
    let mut values: Vec<String> = split_connection(config).secrets.into_iter().map(|(_, value)| value).collect();
    values.push(config.password.clone());
    values.push(config.redis_sentinel_password.clone());
    values.retain(|value| !value.trim().is_empty());
    values
}

/// The secrets [`split_text`] finds in one string (URL userinfo passwords, secret URL params and
/// driver properties, secret `name=value` options).
fn secrets_in_text(key: &str, text: &str) -> Vec<String> {
    split_text(key, text).map(|(_, items)| items.into_iter().map(|(_, value)| value).collect()).unwrap_or_default()
}

/// `text` with every one of `secrets`, and every secret the save path would find in free text,
/// replaced by [`SCRUBBED`]. URL-like secrets (a connection string) are also searched for their
/// own parts, since an error usually echoes only the password of a URL.
pub fn scrub_text(text: &str, secrets: &[String]) -> String {
    let url_like = |value: &str| value.contains("://") || value.to_ascii_lowercase().contains("jdbc:");
    let mut found: Vec<String> = Vec::new();
    for secret in secrets {
        found.push(secret.clone());
        if url_like(secret) || secret.contains('=') {
            found.extend(secrets_in_text("url", secret));
        }
    }
    found.extend(secrets_in_text("message", text));
    for token in text.split_whitespace() {
        let token =
            token.trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '(' | ')' | '<' | '>' | '[' | ']' | ','));
        if url_like(token) {
            found.extend(secrets_in_text("url", token));
        }
    }
    found.retain(|value| !value.trim().is_empty() && value != SCRUBBED);
    // Longest first, so a secret that contains another one is replaced whole.
    found.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    found.dedup();
    let mut scrubbed = text.to_string();
    for secret in &found {
        scrubbed = if secret.chars().count() >= SUBSTRING_SCRUB_MIN_CHARS {
            scrubbed.replace(secret.as_str(), SCRUBBED)
        } else {
            replace_whole_tokens(&scrubbed, secret)
        };
    }
    scrubbed
}

/// Replaces the occurrences of `needle` that are not part of a longer alphanumeric run.
fn replace_whole_tokens(text: &str, needle: &str) -> String {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut previous: Option<char> = None;
    while let Some(index) = rest.find(needle) {
        let before = rest[..index].chars().next_back().or(previous);
        let after = rest[index + needle.len()..].chars().next();
        let bounded = !before.is_some_and(is_word) && !after.is_some_and(is_word);
        out.push_str(&rest[..index]);
        out.push_str(if bounded { SCRUBBED } else { needle });
        previous = needle.chars().next_back();
        rest = &rest[index + needle.len()..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod scrub_tests {
    use super::*;

    #[test]
    fn scrubs_given_secrets_urls_and_params() {
        let secrets = vec!["S3cr3t-p24".to_string(), "postgres://admin:UrlPass9@db:5432/app".to_string()];
        let text = "login failed for S3cr3t-p24; tried postgres://admin:UrlPass9@db:5432/app and \
                    mysql://root:Other77@h/x?sslpassword=KeyPw1&ssl=1 with password=Opt1234 (pwd=Zz99)";
        let scrubbed = scrub_text(text, &secrets);
        for secret in ["S3cr3t-p24", "UrlPass9", "Other77", "KeyPw1", "Opt1234"] {
            assert!(!scrubbed.contains(secret), "{secret} left in {scrubbed}");
        }
        assert!(scrubbed.contains("login failed for ***"), "{scrubbed}");
        assert!(scrubbed.contains("ssl=1"), "non-secret params stay: {scrubbed}");
    }

    #[test]
    fn short_secrets_replace_whole_tokens_only() {
        let scrubbed = scrub_text("password ab rejected: absent table ab", &["ab".to_string()]);
        assert_eq!(scrubbed, "password *** rejected: absent table ***");
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;
    use crate::secrets::MemorySecretStore;

    fn db(db_type: DatabaseType) -> Value {
        serde_json::to_value(db_type).unwrap()
    }

    fn connection(fields: Value) -> ConnectionConfig {
        let mut config = json!({ "name": "n", "host": "h", "port": 1, "username": "u", "password": "",
            "database": null, "db_type": "mysql" });
        for (key, value) in fields.as_object().unwrap() {
            config[key] = value.clone();
        }
        serde_json::from_value(config).unwrap()
    }

    fn mq(id: &str, system: &str, external: Value) -> ConnectionConfig {
        let mut config = json!({ "systemKind": system, "adminUrl": "", "auth": { "kind": "none" }, "extra": {} });
        for (key, value) in external.as_object().unwrap() {
            config[key] = value.clone();
        }
        connection(json!({ "id": id, "db_type": db(DatabaseType::MessageQueue), "external_config": config }))
    }

    const KAFKA_JAAS: &str =
        r#"org.apache.kafka.common.security.plain.PlainLoginModule required username="u" password="jaas-s10";"#;
    const KAFKA_OAUTH_JAAS: &str = r#"org.apache.kafka.common.security.oauthbearer.OAuthBearerLoginModule required clientId="c" clientSecret="oauth-s18";"#;

    /// One config per secret kind (the importer's `expected_secrets()` cases plus
    /// the dbx-core top-level and transport-layer keys), with its accounts.
    fn fixtures() -> Vec<(ConnectionConfig, Vec<(&'static str, &'static str)>)> {
        vec![
            (
                connection(json!({
                    "id": "c1", "password": "pw-s1", "redis_sentinel_password": "rs-s2",
                    "connection_string": "postgres://u:cs-s3@h/db", "init_script": "CREATE SECRET (SECRET 'is-s4');",
                    "transport_layers": [
                        { "type": "ssh", "id": "hop1", "host": "j", "password": "ssh-s5", "key_passphrase": "kp-s6" },
                        { "type": "proxy", "id": "", "host": "p", "password": "px-s7" },
                        { "type": "http_tunnel", "id": "ht", "url": "https://tun:tu-s8@t.example/t.php",
                            "token": "tok-s9" }
                    ]
                })),
                vec![
                    ("connection:c1:password", "pw-s1"),
                    ("connection:c1:redis_sentinel_password", "rs-s2"),
                    ("connection:c1:connection_string", "postgres://u:cs-s3@h/db"),
                    ("connection:c1:init_script", "CREATE SECRET (SECRET 'is-s4');"),
                    ("connection:c1:transport_layers.hop1.ssh_password", "ssh-s5"),
                    ("connection:c1:transport_layers.hop1.ssh_key_passphrase", "kp-s6"),
                    ("connection:c1:transport_layers.1.proxy_password", "px-s7"),
                    ("connection:c1:transport_layers.ht.http_tunnel_token", "tok-s9"),
                    ("connection:c1:transport_layers[2].url#password", "tu-s8"),
                ],
            ),
            (
                connection(json!({ "id": "mqtt1", "db_type": db(DatabaseType::Mqtt),
                    "external_config": { "auth": { "kind": "basic", "password": "mqtt-s2" } } })),
                vec![("connection:mqtt1:mqtt.auth.password", "mqtt-s2")],
            ),
            (
                mq(
                    "rocket1",
                    "rocketmq",
                    json!({ "extra": { "namesrvAddr": "h:9876", "accessKey": "rocket-id",
                    "secretKey": "rocket-s8" } }),
                ),
                vec![("connection:rocket1:external_config.extra.secretKey", "rocket-s8")],
            ),
            (
                mq(
                    "kafka1",
                    "kafka",
                    json!({ "extra": { "bootstrapServers": "h:9092", "saslPassword": "kafka-s9",
                    "properties": { "sasl.jaas.config": KAFKA_JAAS, "basic.auth.user.info": "u:info-s11",
                        "sasl.kerberos.service.name": "kafka" } } }),
                ),
                vec![
                    ("connection:kafka1:external_config.extra.saslPassword", "kafka-s9"),
                    ("connection:kafka1:external_config.extra.properties.sasl.jaas.config", KAFKA_JAAS),
                    ("connection:kafka1:external_config.extra.properties.basic.auth.user.info", "u:info-s11"),
                ],
            ),
            (
                mq("kafka2", "kafka", json!({ "extra": { "properties": { "sasl.jaas.config": KAFKA_OAUTH_JAAS } } })),
                vec![("connection:kafka2:external_config.extra.properties.sasl.jaas.config", KAFKA_OAUTH_JAAS)],
            ),
            (
                mq("rabbit1", "rabbitmq", json!({ "extra": { "addresses": "h:5672", "password": "rabbit-s11" } })),
                vec![("connection:rabbit1:external_config.extra.password", "rabbit-s11")],
            ),
            (
                mq(
                    "pulsar1",
                    "pulsar",
                    json!({ "adminUrl": "http://admin:admin-s17@broker:8080/admin",
                    "auth": { "kind": "token", "token": "mqtok-s12" }, "tokenSigning": { "key": "sign-s13" } }),
                ),
                vec![
                    ("connection:pulsar1:external_config.adminUrl#password", "admin-s17"),
                    ("connection:pulsar1:mq.auth.token", "mqtok-s12"),
                    ("connection:pulsar1:mq.token_signing.key", "sign-s13"),
                ],
            ),
            (
                connection(json!({ "id": "nacos1", "db_type": db(DatabaseType::Nacos), "external_config": {
                    "auth": { "kind": "usernamePassword", "password": "nacos-s14" },
                    "rnacosConsoleAuth": { "kind": "usernamePassword", "password": "console-s15" } } })),
                vec![
                    ("connection:nacos1:nacos.auth.password", "nacos-s14"),
                    ("connection:nacos1:nacos.auth.rnacos_console_password", "console-s15"),
                ],
            ),
            (
                connection(json!({ "id": "cass1", "db_type": db(DatabaseType::Cassandra), "external_config": {
                    "tls": { "truststore_password": "ts-s16", "keystore_password": "ks-s17" } } })),
                vec![
                    ("connection:cass1:cassandra.tls.truststore_password", "ts-s16"),
                    ("connection:cass1:cassandra.tls.keystore_password", "ks-s17"),
                ],
            ),
            (
                connection(json!({
                    "id": "free1", "host": "dbuser:host-s15@db.example.com",
                    "url_params": "useSSL=true&password=urlp-s13&serverTimezone=UTC",
                    "agent_java_options": ["-Xmx512m", "-Djavax.net.ssl.keyStorePassword=jks-s14",
                        "a=b password=multi-s25", "-Dtoken=\"quoted s26\""],
                    "external_config": { "apiKey": ["arr-s19", 20], "passwd": 9876543210123u64,
                        "pwd": "pwd-s20", "authorization": "Bearer authz-s21" }
                })),
                vec![
                    ("connection:free1:host#password", "host-s15"),
                    ("connection:free1:url_params#password", "urlp-s13"),
                    ("connection:free1:agent_java_options[1]#javax.net.ssl.keyStorePassword", "jks-s14"),
                    ("connection:free1:agent_java_options[2]#password", "multi-s25"),
                    ("connection:free1:agent_java_options[3]#token", "quoted s26"),
                    ("connection:free1:external_config.apiKey", r#"["arr-s19",20]"#),
                    ("connection:free1:external_config.passwd", "9876543210123"),
                    ("connection:free1:external_config.pwd", "pwd-s20"),
                    ("connection:free1:external_config.authorization", "Bearer authz-s21"),
                ],
            ),
            (
                connection(json!({ "id": "jdbc1", "db_type": db(DatabaseType::Jdbc), "external_config": {
                    "url": "jdbc:sqlserver://h:1433;databaseName=x;password=jdbc-s22;user=sa",
                    "endpoint": "jdbc:odbc:DSN;UID=sa;PWD=odbc-s23",
                    "adminUrl": "jdbc:sqlserver://u:ui-s27@h:1433;user=a@corp;password=at-s24",
                    "connectUrl": "foo;token=a password=nest-s28"
                } })),
                vec![
                    ("connection:jdbc1:external_config.url#password", "jdbc-s22"),
                    ("connection:jdbc1:external_config.endpoint#PWD", "odbc-s23"),
                    ("connection:jdbc1:external_config.adminUrl#password", "at-s24"),
                    ("connection:jdbc1:external_config.adminUrl#password[1]", "ui-s27"),
                    // The JDBC property spans the option the option scan cut first;
                    // that part goes back into it, so one secret holds both.
                    ("connection:jdbc1:external_config.connectUrl#token", "a password=nest-s28"),
                ],
            ),
            // MQ live keys per auth kind; a field of an unselected kind is kept
            // under its path so the round trip is exact.
            (
                mq(
                    "mqbasic",
                    "kafka",
                    json!({ "auth": { "kind": "basic", "username": "u",
                    "password": "mqpw-s30", "token": "inactive-s31" } }),
                ),
                vec![
                    ("connection:mqbasic:mq.auth.password", "mqpw-s30"),
                    ("connection:mqbasic:external_config.auth.token", "inactive-s31"),
                ],
            ),
            (
                mq("mqapikey", "kafka", json!({ "auth": { "kind": "apiKey", "value": "apikey-s32" } })),
                vec![("connection:mqapikey:mq.auth.api_key_value", "apikey-s32")],
            ),
            (
                mq(
                    "mqoauth",
                    "kafka",
                    json!({ "auth": { "kind": "oauth2", "clientId": "c",
                    "clientSecret": "oauth-s33" } }),
                ),
                vec![("connection:mqoauth:mq.auth.client_secret", "oauth-s33")],
            ),
        ]
    }

    fn store_of(secrets: &[(String, String)]) -> MemorySecretStore {
        MemorySecretStore { items: secrets.iter().cloned().collect() }
    }

    fn as_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(a, v)| (a.to_string(), v.to_string())).collect()
    }

    #[test]
    fn split_then_hydrate_round_trips() {
        for (config, expected) in fixtures() {
            let split = split_connection(&config);
            let moved: BTreeMap<String, String> = split.secrets.iter().cloned().collect();
            assert_eq!(moved.len(), split.secrets.len(), "{}: duplicate account", config.id);
            assert_eq!(moved, as_map(&expected), "{}", config.id);
            assert_ne!(split.blanked, config, "{}", config.id);
            let mut hydrated = split.blanked.clone();
            let missing = hydrate_connection(&mut hydrated, &store_of(&split.secrets)).unwrap();
            assert!(missing.is_empty(), "{}: {missing:?}", config.id);
            assert_eq!(hydrated, config, "{}", config.id);
            // Splitting the blanked form again finds nothing.
            assert!(split_connection(&split.blanked).secrets.is_empty(), "{}", config.id);
        }
    }

    #[test]
    fn blanked_config_json_has_no_secret() {
        for (config, _) in fixtures() {
            let split = split_connection(&config);
            let json = serde_json::to_string(&split.blanked).unwrap();
            for (account, value) in &split.secrets {
                assert!(!json.contains(value.as_str()), "{account} leaked into {json}");
            }
            // Every `-s<digits>` marker a fixture plants in its input, nested or not.
            let source = serde_json::to_string(&config).unwrap();
            let mut markers = Vec::new();
            for (at, _) in source.match_indices("-s") {
                let digits: String = source[at + 2..].chars().take_while(char::is_ascii_digit).collect();
                if !digits.is_empty() {
                    markers.push(format!("-s{digits}"));
                }
            }
            assert!(!markers.is_empty(), "{}: fixture has no marker", config.id);
            for marker in markers {
                assert!(!json.contains(&marker), "{marker} leaked into {json}");
            }
        }
        let free = split_connection(&fixtures()[9].0).blanked;
        assert_eq!(free.host, "dbuser:$dbx-secret(password)@db.example.com");
        assert_eq!(free.url_params.as_deref(), Some("useSSL=true&password=$dbx-secret(password)&serverTimezone=UTC"));
        assert_eq!(free.agent_java_options[3], "-Dtoken=\"$dbx-secret(token)\"");
        assert_eq!(free.external_config.as_ref().unwrap()["passwd"], Value::Null);
        assert_eq!(free.external_config.as_ref().unwrap()["apiKey"], json!([]));
        let c1 = split_connection(&fixtures()[0].0).blanked;
        assert_eq!((c1.connection_string, c1.init_script), (None, None));
    }

    #[test]
    fn save_password_false_drops_password() {
        let mut config = fixtures()[0].0.clone();
        config.save_password = false;
        let split = split_connection(&config);
        assert_eq!(split.blanked.password, "");
        assert!(split.secrets.iter().all(|(account, _)| account != "connection:c1:password"));
        assert!(split.secrets.iter().all(|(_, value)| value != "pw-s1"));
        // A stale Keychain item is never read back for a "don't save" connection.
        let mut store = store_of(&split.secrets);
        store.items.insert("connection:c1:password".into(), "stale".into());
        let mut hydrated = split.blanked.clone();
        hydrate_connection(&mut hydrated, &store).unwrap();
        assert_eq!(hydrated.password, "");
        config.password.clear();
        assert_eq!(hydrated, config);
        // ... but the account is still listed, so a save can delete it.
        assert!(connection_accounts(&config).contains(&"connection:c1:password".to_string()));
    }

    /// dbx-core drops the live Nacos passwords with `password` when
    /// `save_password` is false (`storage.rs` `persist_nacos_auth_secrets_in_tx`).
    #[test]
    fn save_password_false_drops_nacos_passwords() {
        let mut config = fixtures()[7].0.clone();
        config.save_password = false;
        let split = split_connection(&config);
        assert!(split.secrets.is_empty(), "{:?}", split.secrets.iter().map(|(a, _)| a).collect::<Vec<_>>());
        let auth = |config: &ConnectionConfig, object: &str| config.external_config.as_ref().unwrap()[object].clone();
        assert_eq!(auth(&split.blanked, "auth")["password"], json!(""));
        assert_eq!(auth(&split.blanked, "rnacosConsoleAuth")["password"], json!(""));
        let mut store = MemorySecretStore::default();
        store.items.insert("connection:nacos1:nacos.auth.password".into(), "stale".into());
        store.items.insert("connection:nacos1:nacos.auth.rnacos_console_password".into(), "stale".into());
        let mut hydrated = split.blanked.clone();
        hydrate_connection(&mut hydrated, &store).unwrap();
        assert_eq!(hydrated, split.blanked);
        // The listed accounts still include them, so a save deletes stale items.
        let accounts = connection_accounts(&config);
        assert!(accounts.contains(&"connection:nacos1:nacos.auth.password".to_string()));
    }

    /// MQ, MQTT and Cassandra secrets do not follow `save_password` in dbx-core.
    #[test]
    fn save_password_false_keeps_other_external_secrets() {
        for index in [1, 6, 8, 11, 12, 13] {
            let (mut config, expected) = fixtures()[index].clone();
            config.save_password = false;
            let split = split_connection(&config);
            let moved: BTreeMap<String, String> = split.secrets.iter().cloned().collect();
            assert_eq!(moved, as_map(&expected), "{}", config.id);
            let mut hydrated = split.blanked.clone();
            hydrate_connection(&mut hydrated, &store_of(&split.secrets)).unwrap();
            assert_eq!(hydrated, config, "{}", config.id);
        }
    }

    /// The importer keeps blanking a field of an unselected auth kind (counted
    /// as discarded); only a GPUI save keeps it.
    #[test]
    fn importer_discards_inactive_auth_fields() {
        let mut map = match serde_json::to_value(&fixtures()[11].0).unwrap() {
            Value::Object(map) => map,
            _ => unreachable!(),
        };
        let split = split_connection_json("mqbasic", &mut map, TopLevel::Stale);
        assert_eq!(split.discarded, 1);
        let accounts: Vec<&str> = split.secrets.iter().map(|(account, _)| account.as_str()).collect();
        assert_eq!(accounts, ["connection:mqbasic:mq.auth.password"]);
        assert_eq!(map["external_config"]["auth"]["token"], json!(""));
    }

    #[test]
    fn missing_items_keep_placeholders_and_are_reported() {
        let (config, _) = &fixtures()[9];
        let split = split_connection(config);
        let mut hydrated = split.blanked.clone();
        let missing = hydrate_connection(&mut hydrated, &MemorySecretStore::default()).unwrap();
        // Nothing leaks, and the next save keeps the placeholder (the secret stays recoverable).
        assert_eq!(hydrated.host, "dbuser:$dbx-secret(password)@db.example.com");
        assert_eq!(hydrated.url_params, split.blanked.url_params);
        assert_eq!(hydrated.agent_java_options, split.blanked.agent_java_options);
        assert_eq!(split_connection(&hydrated).blanked, split.blanked);
        let mut expected = vec![
            "connection:free1:host#password",
            "connection:free1:url_params#password",
            "connection:free1:agent_java_options[1]#javax.net.ssl.keyStorePassword",
            "connection:free1:agent_java_options[2]#password",
            "connection:free1:agent_java_options[3]#token",
        ];
        let mut missing: Vec<&str> = missing.iter().map(String::as_str).collect();
        expected.sort_unstable();
        missing.sort_unstable();
        assert_eq!(missing, expected);
        // Whole fields with no item stay blank and are not reported.
        assert_eq!(hydrated.external_config.as_ref().unwrap()["pwd"], json!(""));
    }

    /// A user's own text that happens to contain a placeholder survives a
    /// save and load untouched; a restored secret is never scanned again.
    #[test]
    fn literal_placeholders_survive_and_restored_values_are_not_rescanned() {
        let config = connection(json!({ "id": "lit", "name": "uses $dbx-secret(x) in a note",
            "url_params": "a=1&password=$dbx-secret(password)~&b=2" }));
        let split = split_connection(&config);
        let mut hydrated = split.blanked.clone();
        let missing = hydrate_connection(&mut hydrated, &store_of(&split.secrets)).unwrap();
        assert_eq!(hydrated, config);
        assert_eq!(missing, ["connection:lit:name#x"]);

        let mut store = MemorySecretStore::default();
        store.items.insert("p#password".into(), "$dbx-secret(other)".into());
        store.items.insert("p#other".into(), "must-not-appear".into());
        let mut text = "password=$dbx-secret(password)".to_string();
        let mut missing = Vec::new();
        hydrate_text(&mut text, &|suffix: &str| format!("p#{suffix}"), &store, &mut missing).unwrap();
        assert_eq!(text, "password=$dbx-secret(other)");
        assert!(missing.is_empty());
    }

    #[test]
    fn tunnel_profile_round_trips() {
        let profiles: Vec<(TransportLayerConfig, Vec<(&str, &str)>)> = vec![
            (
                serde_json::from_value(json!({ "type": "ssh", "id": "tp1", "name": "T", "host": "h",
                    "password": "ssh-t1", "key_passphrase": "kp-t2" }))
                .unwrap(),
                vec![("tunnel_profile:tp1:password", "ssh-t1"), ("tunnel_profile:tp1:key_passphrase", "kp-t2")],
            ),
            (
                serde_json::from_value(json!({ "type": "proxy", "id": "tp3", "host": "p", "username": "u",
                    "password": "px-t3" }))
                .unwrap(),
                vec![("tunnel_profile:tp3:password", "px-t3")],
            ),
            (
                serde_json::from_value(json!({ "type": "http_tunnel", "id": "tp2", "name": "H",
                    "url": "https://tun:tunurl-t4@tunnel.example.com/t.php", "token": "tok-t5" }))
                .unwrap(),
                vec![("tunnel_profile:tp2:url#password", "tunurl-t4"), ("tunnel_profile:tp2:token", "tok-t5")],
            ),
        ];
        for (profile, expected) in profiles {
            let (blanked, secrets) = split_tunnel_profile(&profile);
            let moved: BTreeMap<String, String> = secrets.iter().cloned().collect();
            assert_eq!(moved, as_map(&expected));
            let json = serde_json::to_string(&blanked).unwrap();
            for (account, value) in &secrets {
                assert!(!json.contains(value.as_str()), "{account} leaked into {json}");
            }
            let mut hydrated = blanked.clone();
            assert!(hydrate_tunnel_profile(&mut hydrated, &store_of(&secrets)).unwrap().is_empty());
            assert_eq!(hydrated, profile);
        }
    }

    #[test]
    fn connection_accounts_cover_split_and_shape() {
        for (config, expected) in fixtures() {
            let blanked = split_connection(&config).blanked;
            for accounts in [connection_accounts(&config), connection_accounts(&blanked)] {
                for (account, _) in &expected {
                    // Whole fields of the blanked form are found by their slot, free text by its placeholder.
                    assert!(accounts.contains(&account.to_string()), "{}: {account} not in {accounts:?}", config.id);
                }
                for key in ["password", "redis_sentinel_password", "connection_string", "init_script"] {
                    assert!(accounts.contains(&format!("connection:{}:{key}", config.id)));
                }
            }
        }
        let pulsar = connection_accounts(&fixtures()[6].0);
        assert!(pulsar.contains(&"connection:pulsar1:mq.auth.client_secret".to_string()));
    }

    #[test]
    fn placeholder_suffix_encodes_separators() {
        assert_eq!(placeholder("password[1]"), "$dbx-secret(password[1])");
        assert_eq!(placeholder("db pass)word"), "$dbx-secret(db~20pass~29word)");
        assert_eq!(decode_suffix("db~20pass~29word").as_deref(), Some("db pass)word"));
        assert!(is_placeholder("\"$dbx-secret(token)\""));
        assert!(!is_placeholder("$dbx-secret(a b)"));
        let (text, found) = split_text("url_params", "db password=p1&x=1").unwrap();
        assert_eq!(text, "db password=$dbx-secret(db~20password)&x=1");
        let store = MemorySecretStore { items: found.into_iter().map(|(s, v)| (format!("x#{s}"), v)).collect() };
        let mut restored = text;
        hydrate_text(&mut restored, &|suffix: &str| format!("x#{suffix}"), &store, &mut Vec::new()).unwrap();
        assert_eq!(restored, "db password=p1&x=1");
    }

    #[test]
    fn secret_names() {
        for name in ["password", "saslPassword", "secretKey", "secret_key", "key_passphrase", "token", "apiKey"] {
            assert!(is_secret_name(name), "{name}");
        }
        for name in ["accessKey", "key_path", "client_key_path", "tokenTtl", "save_password_hint_path", "kind"] {
            assert!(!is_secret_name(name), "{name}");
        }
    }

    #[test]
    fn dbx_core_sensitive_names_are_secret() {
        for name in ["pwd", "auth", "Authorization", "jwt", "cookie"] {
            assert!(is_secret_name(name), "{name}");
        }
        for name in ["authMethod", "auth_kind", "author"] {
            assert!(!is_secret_name(name), "{name}");
        }
    }

    #[test]
    fn params_keep_separators_and_names() {
        let mut found = Found::default();
        let text = scrub_params("user=sa;Password=p1;encrypt=true&PWD=p2&token=", &mut found);
        assert_eq!(text, "user=sa;Password=$dbx-secret(Password);encrypt=true&PWD=$dbx-secret(PWD)&token=");
        assert_eq!(found.items, vec![("Password".into(), "p1".into()), ("PWD".into(), "p2".into())]);
    }

    #[test]
    fn options_and_urls_lose_only_the_secret() {
        assert_eq!(
            scrub_option("-Djavax.net.ssl.trustStorePassword=ts"),
            Some((
                "-Djavax.net.ssl.trustStorePassword=".into(),
                "javax.net.ssl.trustStorePassword".into(),
                "ts".into()
            ))
        );
        assert_eq!(scrub_option("-Xmx512m"), None);
        assert_eq!(scrub_option("http://x/?password=y"), None);
        assert_eq!(
            strip_url_userinfo("postgres://u:p%40ss@h:5432/db", false),
            Some(("postgres://u@h:5432/db".into(), "password", "p%40ss".into()))
        );
        assert_eq!(strip_url_userinfo("ssh://git@host/repo", false), None);
        assert_eq!(strip_url_userinfo("u:p@host", false), None);
        assert_eq!(strip_url_userinfo("u:p@host", true), Some(("u@host".into(), "password", "p".into())));
        assert_eq!(
            scrub("endpoint", "https://h/api?region=eu&access_token=t1#frag"),
            (
                "https://h/api?region=eu&access_token=$dbx-secret(access_token)#frag".to_string(),
                pairs(&[("access_token", "t1")])
            )
        );
    }

    /// `split_text` on `text` under `key`: the rewritten text and the moved
    /// `(suffix, value)` pairs.
    fn scrub(key: &str, text: &str) -> (String, Vec<(String, String)>) {
        split_text(key, text).unwrap_or_else(|| (text.to_string(), Vec::new()))
    }

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn jdbc_semicolon_properties_lose_only_the_secret() {
        assert_eq!(
            scrub("url", "jdbc:sqlserver://h:1433;databaseName=x;password=s1;user=sa"),
            (
                "jdbc:sqlserver://h:1433;databaseName=x;password=$dbx-secret(password);user=sa".to_string(),
                pairs(&[("password", "s1")])
            )
        );
        // No `://`, ODBC-style `PWD`, under a key without a URL hint.
        assert_eq!(
            scrub("connection", "jdbc:odbc:DSN;UID=sa;PWD=s2"),
            ("jdbc:odbc:DSN;UID=sa;PWD=$dbx-secret(PWD)".to_string(), pairs(&[("PWD", "s2")]))
        );
        // Dremio legacy `direct=` head, and a `@` inside a property is not userinfo.
        assert_eq!(
            scrub("endpoint", "jdbc:dremio:direct=h:31010;user=a@corp;password=s3"),
            (
                "jdbc:dremio:direct=h:31010;user=a@corp;password=$dbx-secret(password)".to_string(),
                pairs(&[("password", "s3")])
            )
        );
        assert_eq!(
            scrub("adminUrl", "jdbc:sqlserver://u:s4@h:1433;user=a@corp;password=s5"),
            (
                "jdbc:sqlserver://u:$dbx-secret(password[1])@h:1433;user=a@corp;password=$dbx-secret(password)"
                    .to_string(),
                pairs(&[("password", "s5"), ("password[1]", "s4")])
            )
        );
        // A `;` inside userinfo stays part of the password.
        assert_eq!(
            scrub("url", "postgres://u:pa;ss@h/db"),
            ("postgres://u:$dbx-secret(password)@h/db".to_string(), pairs(&[("password", "pa;ss")]))
        );
        // SQL Server's `{...}` escape keeps a `;` inside the value.
        assert_eq!(
            scrub("url", "jdbc:sqlserver://h;password={a;b};encrypt=true"),
            (
                "jdbc:sqlserver://h;password=$dbx-secret(password);encrypt=true".to_string(),
                pairs(&[("password", "{a;b}")])
            )
        );
        // Non-secret properties and a plain host are untouched.
        assert_eq!(scrub("url", "jdbc:sqlserver://h;encrypt=true"), ("jdbc:sqlserver://h;encrypt=true".into(), vec![]));
    }

    #[test]
    fn every_option_in_a_string_is_checked() {
        assert_eq!(
            scrub("note", "a=b password=s1"),
            ("a=b password=$dbx-secret(password)".to_string(), pairs(&[("password", "s1")]))
        );
        assert_eq!(
            scrub("agent_java_options", "-Xmx1g  -Dssl.keyStorePassword=s2 -Dtoken=\"s 3\"\t-Dx=1"),
            (
                "-Xmx1g  -Dssl.keyStorePassword=$dbx-secret(ssl.keyStorePassword) -Dtoken=\"$dbx-secret(token)\"\t-Dx=1"
                    .to_string(),
                pairs(&[("ssl.keyStorePassword", "s2"), ("token", "s 3")])
            )
        );
        assert_eq!(scrub("note", "plain words, no options"), ("plain words, no options".into(), vec![]));
    }

    #[test]
    fn jaas_secret_options() {
        assert!(jaas_has_secret(r#"PlainLoginModule required username="u" password = "p";"#));
        assert!(jaas_has_secret(r#"OAuthBearerLoginModule required clientId="c" clientSecret="s";"#));
        assert!(jaas_has_secret(r#"OAuthBearerLoginModule required client_secret="s";"#));
        assert!(!jaas_has_secret(r#"Krb5LoginModule required useKeyTab=true keyTab="/k" principal="p@R";"#));
    }
}
