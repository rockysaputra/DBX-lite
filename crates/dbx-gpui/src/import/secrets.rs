//! Secrets in the Tauri `dbx.db`: found, moved to a `SecretSink` (the macOS
//! Keychain in the CLI) and scrubbed, all on an in-memory SQLite copy. No
//! plaintext secret is ever written to a file.
//!
//! Keychain naming (service = `app_paths::APP_IDENTIFIER`); the full table,
//! and the rule that GPUI never writes secrets back through dbx-core's
//! plaintext tables, are in `docs/gpui/keychain-accounts.md`:
//! - `connection:<connection id>:<dbx-core secret key>`: every non-empty
//!   `connection_secrets` row (`dbx_core::connection_secrets::secret_account`),
//!   plus inline `config_json` secrets that dbx-core still reads (MQTT
//!   `mqtt.auth.password`; legacy inline mq/nacos/cassandra secrets, which win
//!   over the row exactly as dbx-core's `hydrate_*` does).
//! - `connection:<id>:<json path>`: every other secret-named string in
//!   `config_json` (`is_secret_name`), e.g. MQ `external_config.extra.secretKey`,
//!   `.saslPassword`, `.password`, plus secret Kafka/RabbitMQ client properties.
//! - `tunnel_profile:<profile id>:<json path>` (`password`, `key_passphrase`, `token`, ...).
//! - `ai_config:<id>:<field>` (`ai_configs`), `ai_config:legacy:<field>` (`ai_config`),
//!   `ai_provider_config:<provider>:<field>`: `apiKey`, `customHeaders` and
//!   `<cli>CliEnv` maps as JSON text, other secret-named fields, `proxyUrl#password`.
//! - Free text keeps all but the secret part, which becomes the placeholder
//!   `$dbx-secret(<name>)` and is stored as `<json path>#<name>`:
//!   `url_params#password`, `agent_java_options[i]#<-D name>`, `host#password`,
//!   `url#password`, secret URL query parameters, JDBC `;name=value` driver
//!   properties (`url#PWD`) and every secret option in a string.
//!
//! The per-row rules (connections, tunnel profiles, the generic sweep and free
//! text) live in `crate::secrets::connection`, shared with the GPUI save path.
//! - `app_settings:<local_device_secret|webdav_passwords|webdav_sync_secrets_passphrase|password_hash>`
//!   (strings as is, objects as JSON text). The webdav blobs are encrypted with
//!   `local_device_secret`, which sat next to them, so they move together.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use dbx_core::connection_secrets::secret_account;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde_json::{Map, Value};

use crate::secrets::connection::{split_connection_json, split_json, strip_url_userinfo, TopLevel};
use crate::secrets::tunnel_profile_account;
// The sinks live in `crate::secrets`; re-exported so importer paths keep working.
#[cfg(target_os = "macos")]
pub use crate::secrets::KeychainSecretSink;
pub use crate::secrets::{MemorySecretSink, SecretSink};

/// One secret found in the database. `Debug` never prints the value.
#[derive(Clone)]
pub struct Secret {
    pub kind: &'static str,
    pub value: String,
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secret {{ kind: {:?}, value: <redacted> }}", self.kind)
    }
}

/// Secrets by Keychain account, and the count of stale inline copies that
/// dbx-core never reads (scrubbed, not moved).
#[derive(Debug, Default)]
pub struct Extracted {
    pub secrets: BTreeMap<String, Secret>,
    pub discarded: usize,
}

impl Extracted {
    pub fn is_empty(&self) -> bool {
        self.secrets.is_empty() && self.discarded == 0
    }

    pub fn counts(&self) -> BTreeMap<&'static str, usize> {
        let mut counts = BTreeMap::new();
        for secret in self.secrets.values() {
            *counts.entry(secret.kind).or_insert(0) += 1;
        }
        counts
    }

    fn put(&mut self, kind: &'static str, account: String, value: String) {
        self.secrets.insert(account, Secret { kind, value });
    }

    /// In order, so a later account replaces an earlier one (an inline
    /// mq/nacos/cassandra secret wins over its `connection_secrets` row).
    fn put_all(&mut self, kind: &'static str, secrets: Vec<(String, String)>) {
        for (account, value) in secrets {
            self.put(kind, account, value);
        }
    }
}

pub const KIND_CONNECTION: &str = "connection";
pub const KIND_CONNECTION_INLINE: &str = "connection_inline";
pub const KIND_TUNNEL_PROFILE: &str = "tunnel_profile";
pub const KIND_AI: &str = "ai";
pub const KIND_APP_SETTINGS: &str = "app_settings";

const APP_SETTINGS_SECRET_KEYS: [&str; 4] =
    ["local_device_secret", "webdav_passwords", "webdav_sync_secrets_passphrase", "password_hash"];

/// Opens `path` read-only with `immutable=1`: SQLite takes no locks and never
/// touches `-wal`/`-shm` (uncheckpointed WAL frames are not seen).
pub fn open_immutable(path: &Path) -> Result<Connection, String> {
    let mut uri = String::from("file:");
    for byte in path.as_os_str().as_encoded_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => uri.push(*byte as char),
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri.push_str("?immutable=1");
    Connection::open_with_flags(&uri, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI)
        .map_err(|error| format!("open {} read-only: {error}", path.display()))
}

/// An in-memory copy of `source` with every secret extracted and scrubbed,
/// then `VACUUM`ed so no freed page keeps the old bytes. Temp storage is kept
/// in memory too.
pub fn sanitized_copy(source: &Connection) -> Result<(Connection, Extracted), String> {
    let mut memory = Connection::open_in_memory().map_err(|error| error.to_string())?;
    memory
        .execute_batch("PRAGMA temp_store = MEMORY; PRAGMA secure_delete = ON;")
        .map_err(|error| error.to_string())?;
    {
        let backup = rusqlite::backup::Backup::new(source, &mut memory).map_err(|error| error.to_string())?;
        backup
            .run_to_completion(1024, std::time::Duration::ZERO, None)
            .map_err(|error| format!("copy dbx.db into memory: {error}"))?;
    }
    let tx = memory.transaction().map_err(|error| error.to_string())?;
    let extracted = extract(&tx, true)?;
    tx.commit().map_err(|error| error.to_string())?;
    memory.execute_batch("VACUUM").map_err(|error| format!("VACUUM: {error}"))?;
    if !extract(&memory, false)?.is_empty() {
        return Err("secrets remain after scrubbing; refusing to copy dbx.db".into());
    }
    Ok((memory, extracted))
}

/// Finds every secret in `conn`; with `scrub`, also removes them in place.
pub fn extract(conn: &Connection, scrub: bool) -> Result<Extracted, String> {
    let mut out = Extracted::default();
    connection_secrets(conn, scrub, &mut out)?;
    connections(conn, scrub, &mut out)?;
    tunnel_profiles(conn, scrub, &mut out)?;
    ai_configs(conn, scrub, &mut out)?;
    app_settings(conn, scrub, &mut out)?;
    Ok(out)
}

fn has_table(conn: &Connection, table: &str) -> Result<bool, String> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)", [table], |row| {
        row.get(0)
    })
    .map_err(|error| error.to_string())
}

fn rows(conn: &Connection, sql: &str) -> Result<Vec<(String, String)>, String> {
    let mut stmt = conn.prepare(sql).map_err(|error| error.to_string())?;
    let mapped = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).map_err(|error| error.to_string())?;
    mapped.collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())
}

fn connection_secrets(conn: &Connection, scrub: bool, out: &mut Extracted) -> Result<(), String> {
    if !has_table(conn, "connection_secrets")? {
        return Ok(());
    }
    let mut stmt =
        conn.prepare("SELECT connection_id, key, secret FROM connection_secrets").map_err(|e| e.to_string())?;
    let mapped = stmt
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)))
        .map_err(|e| e.to_string())?;
    for row in mapped {
        let (id, key, secret) = row.map_err(|e| e.to_string())?;
        if !secret.is_empty() {
            out.put(KIND_CONNECTION, secret_account(&id, &key), secret);
        }
    }
    drop(stmt);
    if scrub {
        conn.execute("DELETE FROM connection_secrets", []).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Keychain account for the password of a `user:pass@` WebDAV endpoint from
/// localStorage `dbx-webdav-endpoint`.
pub const WEBDAV_ENDPOINT_PASSWORD_ACCOUNT: &str = "app_settings:dbx-webdav-endpoint#password";

/// Splits `user:pass@` out of a WebDAV endpoint: `(endpoint without the
/// password, password)`. `None` when there is no password to move.
pub fn scrub_webdav_endpoint(endpoint: &str) -> Option<(String, String)> {
    strip_url_userinfo(endpoint, false).map(|(rebuilt, _, password)| (rebuilt, password))
}

fn connections(conn: &Connection, scrub: bool, out: &mut Extracted) -> Result<(), String> {
    if !has_table(conn, "connections")? {
        return Ok(());
    }
    for (id, json) in rows(conn, "SELECT id, config_json FROM connections")? {
        let Ok(Value::Object(mut config)) = serde_json::from_str::<Value>(&json) else {
            // Unreadable rows cannot be checked for secrets; dbx-core cannot load them either.
            out.discarded += 1;
            if scrub {
                conn.execute("DELETE FROM connections WHERE id = ?1", [&id]).map_err(|e| e.to_string())?;
            }
            continue;
        };
        let before = config.clone();
        // dbx-core's `load_connections` overwrites the top-level secrets from
        // `connection_secrets`, so an inline copy is stale: scrubbed, not moved.
        let split = split_connection_json(&id, &mut config, TopLevel::Stale);
        out.discarded += split.discarded;
        out.put_all(KIND_CONNECTION_INLINE, split.secrets);

        if scrub && config != before {
            let json = serde_json::to_string(&Value::Object(config)).map_err(|e| e.to_string())?;
            conn.execute("UPDATE connections SET config_json = ?1 WHERE id = ?2", params![json, id])
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn tunnel_profiles(conn: &Connection, scrub: bool, out: &mut Extracted) -> Result<(), String> {
    if !has_table(conn, "tunnel_profiles")? {
        return Ok(());
    }
    for (id, json) in rows(conn, "SELECT id, config_json FROM tunnel_profiles")? {
        let Ok(Value::Object(mut profile)) = serde_json::from_str::<Value>(&json) else {
            out.discarded += 1;
            if scrub {
                conn.execute("DELETE FROM tunnel_profiles WHERE id = ?1", [&id]).map_err(|e| e.to_string())?;
            }
            continue;
        };
        let before = profile.clone();
        // `password`, `key_passphrase`, `token` (TransportLayerConfig), and any other secret-named field.
        out.put_all(KIND_TUNNEL_PROFILE, split_json(&mut profile, &|path: &str| tunnel_profile_account(&id, path)));
        if scrub && profile != before {
            let json = serde_json::to_string(&Value::Object(profile)).map_err(|e| e.to_string())?;
            conn.execute("UPDATE tunnel_profiles SET config_json = ?1 WHERE id = ?2", params![json, id])
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Moves the non-empty header and CLI environment maps (`customHeaders`,
/// `<cli>CliEnv`: Authorization headers, `*_API_KEY` variables) as JSON text;
/// the sweep then takes `apiKey`, other secret-named fields, and the password
/// of a `proxyUrl` / `endpoint` with `user:pass@` (`proxyUrl#password`).
fn ai_secrets(prefix: &str, config: &mut Map<String, Value>, out: &mut Extracted) -> bool {
    let before = config.clone();
    for (key, value) in config.iter_mut() {
        let is_map = key == "customHeaders" || key.ends_with("CliEnv") || key.ends_with("_cli_env");
        if let (true, Value::Object(map)) = (is_map, &mut *value) {
            if !map.is_empty() {
                out.put(KIND_AI, format!("{prefix}:{key}"), Value::Object(std::mem::take(map)).to_string());
            }
        }
    }
    out.put_all(KIND_AI, split_json(config, &|path: &str| format!("{prefix}:{path}")));
    *config != before
}

fn ai_configs(conn: &Connection, scrub: bool, out: &mut Extracted) -> Result<(), String> {
    let tables = [
        ("ai_config", "SELECT CAST(id AS TEXT), config_json FROM ai_config", "ai_config:legacy", "id"),
        (
            "ai_provider_configs",
            "SELECT provider, config_json FROM ai_provider_configs",
            "ai_provider_config:",
            "provider",
        ),
        ("ai_configs", "SELECT id, config_json FROM ai_configs", "ai_config:", "id"),
    ];
    for (table, select, prefix, key_column) in tables {
        if !has_table(conn, table)? {
            continue;
        }
        for (key, json) in rows(conn, select)? {
            let account_prefix = if prefix.ends_with(':') { format!("{prefix}{key}") } else { prefix.to_string() };
            let Ok(Value::Object(mut config)) = serde_json::from_str::<Value>(&json) else {
                out.discarded += 1;
                if scrub {
                    conn.execute(&format!("DELETE FROM {table} WHERE {key_column} = ?1"), [&key])
                        .map_err(|e| e.to_string())?;
                }
                continue;
            };
            if ai_secrets(&account_prefix, &mut config, out) && scrub {
                let json = serde_json::to_string(&Value::Object(config)).map_err(|e| e.to_string())?;
                conn.execute(
                    &format!("UPDATE {table} SET config_json = ?1 WHERE {key_column} = ?2"),
                    params![json, key],
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

fn app_settings(conn: &Connection, scrub: bool, out: &mut Extracted) -> Result<(), String> {
    if !has_table(conn, "app_settings")? {
        return Ok(());
    }
    let json: Option<String> = conn
        .query_row("SELECT settings_json FROM app_settings WHERE id = 1", [], |row| row.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(json) = json else {
        return Ok(());
    };
    let Ok(Value::Object(mut settings)) = serde_json::from_str::<Value>(&json) else {
        out.discarded += 1;
        if scrub {
            conn.execute("DELETE FROM app_settings WHERE id = 1", []).map_err(|e| e.to_string())?;
        }
        return Ok(());
    };
    let mut changed = false;
    for key in APP_SETTINGS_SECRET_KEYS {
        let Some(value) = settings.remove(key) else {
            continue;
        };
        changed = true;
        let text = match value {
            Value::String(text) => text,
            Value::Null => continue,
            other => other.to_string(),
        };
        if !text.is_empty() {
            out.put(KIND_APP_SETTINGS, format!("app_settings:{key}"), text);
        }
    }
    let before = settings.clone();
    out.put_all(KIND_APP_SETTINGS, split_json(&mut settings, &|path: &str| format!("app_settings:{path}")));
    changed |= settings != before;
    if scrub && changed {
        let json = serde_json::to_string(&Value::Object(settings)).map_err(|e| e.to_string())?;
        conn.execute("UPDATE app_settings SET settings_json = ?1 WHERE id = 1", [json]).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::connection::url_has_credentials;

    #[test]
    fn detects_url_credentials() {
        assert!(url_has_credentials("http://u:p@proxy:8080"));
        assert!(url_has_credentials("socks5://u@proxy"));
        assert!(!url_has_credentials("http://proxy:8080/a@b"));
        assert!(!url_has_credentials(""));
    }

    /// The scrub copy is a `:memory:` database whose temp storage (sorts,
    /// `VACUUM`'s temp db) is in memory too, so SQLite never writes it to a
    /// temp file. Writing to a file happens only in `write_seeded_db`, after scrubbing.
    #[test]
    fn sanitized_copy_stays_in_memory() {
        let source = Connection::open_in_memory().unwrap();
        source
            .execute_batch(
                "CREATE TABLE connection_secrets (connection_id TEXT, key TEXT, secret TEXT);
                 INSERT INTO connection_secrets VALUES ('c', 'password', 'pw');",
            )
            .unwrap();
        let (memory, extracted) = sanitized_copy(&source).unwrap();
        let temp_store: i64 = memory.query_row("PRAGMA temp_store", [], |row| row.get(0)).unwrap();
        assert_eq!(temp_store, 2, "temp_store must be MEMORY");
        assert!(memory.path().is_none_or(str::is_empty), "{:?}", memory.path());
        assert_eq!(extracted.secrets["connection:c:password"].value, "pw");
        let left: i64 = memory.query_row("SELECT COUNT(*) FROM connection_secrets", [], |row| row.get(0)).unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn secret_debug_is_redacted() {
        let secret = Secret { kind: KIND_AI, value: "sk-123".into() };
        assert!(!format!("{secret:?}").contains("sk-123"));
    }
}
