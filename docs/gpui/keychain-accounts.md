# Keychain accounts for DBX GPUI secrets

The importer (`cargo run -p dbx-gpui --bin dbx-gpui-import`) moves every secret out of the Tauri `dbx.db` into the macOS Keychain. The GPUI `dbx.db` it writes holds **no** secrets. Each later phase that needs a secret reads it from the Keychain using the names below.

Source of truth:
- `crates/dbx-gpui/src/secrets/connection.rs`: the rules, shared by the importer and the GPUI save/load path. `split_connection` / `hydrate_connection` / `connection_accounts` and `split_tunnel_profile` / `hydrate_tunnel_profile` work on a `ConnectionConfig` / `TransportLayerConfig`; the importer runs the same JSON functions (`split_connection_json`, `split_json`) on `dbx.db` rows.
- `crates/dbx-gpui/src/secrets/mod.rs`: the account helpers `connection_account(id, key)` (= dbx-core `secret_account`) and `tunnel_profile_account(id, path)`.
- `crates/dbx-gpui/src/secrets/store.rs`: `SecretSink` / `SecretStore`, `KeychainSecretStore` (the app; `KeychainSecretSink` is the importer's alias for it; buffers until `flush`) and `MemorySecretStore` (tests). The Keychain store uses the single vault item described under "Service and physical layout".
- `crates/dbx-gpui/src/import/secrets.rs`: the importer's per-table extraction (`connection_secrets` rows, AI configs, `app_settings`).

## Rule: never write secrets back through dbx-core's plaintext tables

dbx-core `Storage` keeps secrets in plaintext:
- `connection_secrets`;
- inline in `connections.config_json` (for example MQTT auth and MQ `extra`);
- `tunnel_profiles.config_json`;
- the AI config tables;
- `app_settings`.

GPUI must **never** save a secret through those paths. Before a phase saves connections, tunnel profiles, AI configs or WebDAV credentials, it must:
1. put the secret in the Keychain under the account below;
2. blank it in the object it hands to dbx-core (`""`, or `null` for `connection_string` / `init_script`);
3. hydrate it from the Keychain when loading.

`dbx-gpui-import --reseed` refuses to back up a target that holds a secret, so a regression shows up there.

## Service and physical layout

Every secret lives in **one** generic-password item: **service** `app_paths::APP_IDENTIFIER` (today `com.dbx.lite.gpui-dev`; it becomes the app identity at cutover) and **account** `vault`. The item's data is a UTF-8 JSON object that maps each logical account in the table below to its secret string, for example `{"connection:c1:password":"…","tunnel_profile:p1:password":"…"}`. The "accounts" in this document are keys of that object, not separate Keychain items.

Why one item: a login-Keychain item trusts only the binary that created it. Any other binary, such as the importer next to the app or a rebuilt dev binary (new code hash), triggers a "wants to access your keychain" prompt for **each item**. With one item per account the app asks dozens of times per new build. With one vault item it asks once per binary. Click **Always Allow** once after each new build.

Behaviour (`crates/dbx-gpui/src/secrets/store.rs`, `VaultStore`):
- **Lazy, cached reads.** The vault is read on the first `load` and then served from memory. A missing item counts as an empty object.
- **Buffered changes, written only by `flush`.** `store` and `delete` only record the change. `load` on the same instance sees it at once, but nothing reaches the Keychain until `SecretSink::flush`, so callers must flush after each batch (see the `SecretStore` trait doc). A flush re-reads the item, applies every pending change and writes the whole object back once, so entries another process added in the meantime survive. A flush whose changes are all no-ops against the cached vault (the same value again, or deleting an absent account) does no I/O. Deleting the last entry leaves an empty `{}` vault; the item is never removed. A failed flush drops its changes and clears the cache.
- **App saves.** `ConnectionRepository` flushes the new secrets before it writes the blanked configs to Storage, then deletes the stale accounts and flushes again. Each save costs one re-read and at most one write per phase (new secrets, then stale deletes). A save that changes nothing costs no Keychain I/O.
- **One write per import.** `KeychainSecretSink` is the same type as `KeychainSecretStore`. `import_from_tauri` calls `flush` once, after the last secret and **before** the scrubbed `dbx.db` is written or a `--reseed` backup is made. A failed flush fails the import with nothing else written. A re-run merges into the vault, so it is idempotent.
- **Pre-vault items are ignored.** A short-lived build stored one item per account (service `com.dbx.lite.gpui-dev`, account `connection:…`). Those items are not read or migrated. Re-running the import fills the vault, and the old items can be deleted in Keychain Access.
- **Corrupt vault.** Data that is not a JSON object of strings is an error naming the service. Neither the content nor the parser message (which can quote it) is reported, and the item is never overwritten. Fix or delete the `vault` item by hand (Keychain Access).
- Errors and `Debug` output never contain secret values.

Two processes can still race between one's re-read and its write. The importer tells the owner to quit DBX GPUI first.

Tests: unit tests use an in-memory backend. The ignored `keychain_store_round_trip` test uses only the service `com.dbx.lite.gpui-dev.test` and deletes its `vault` item afterwards.

## Accounts

`<path>` is the JSON path inside the stored object: keys joined with `.`, array items as `[i]`. For example `external_config.extra.secretKey`.

`<path>#<name>` names the secret **part** of a free-text field. The field keeps everything else, so it still parses, and the part is replaced by a **placeholder** (below) that hydrate swaps back:
- `url_params#<param>`: the value of a secret-named `name=value` pair (`password`, `pwd`, `token`, `secret`, ...), separated by `&` or `;`. Example: `useSSL=true&password=$dbx-secret(password)&serverTimezone=UTC`.
- `agent_java_options[i]#<name>` (or `<path>#<name>` in any string): the value of each whitespace-separated `name=value`, `-D<name>=value` or `--name=value` option whose name is secret, such as `javax.net.ssl.keyStorePassword` or `trustStorePassword`. Every option in the string is checked (`a=b password=c` gives `#password`). A double-quoted value (`-Dtoken="a b"`) is one value: the quotes stay around the placeholder (`-Dtoken="$dbx-secret(token)"`) and the item holds `a b`.
- `<url field>#<property>`: the value of a secret-named JDBC driver property, one of the `;`-separated `name=value` segments after the first `;` past the scheme, with or without a `?`. Examples: `jdbc:sqlserver://h:1433;databaseName=x;password=$dbx-secret(password);user=sa` (`#password`), `jdbc:odbc:DSN;UID=sa;PWD=$dbx-secret(PWD)` (`#PWD`), `jdbc:dremio:direct=h:31010;password=...`. It applies to any string with `://` or `jdbc:`, or under a host/URL-like key (see the next item). The URL keeps `name=` and every `;`. A SQL Server `{...}` value can contain `;` and moves whole. A `@` inside a property (`user=a@corp`) is not taken for userinfo.
- `<url field>#password`: the password in `user:pass@` userinfo, taken from `host`, a tunnel `url`, an MQ `adminUrl`, an AI `proxyUrl` / `endpoint`, `serverAddr`, or any other string. A string with `://` qualifies; a string without a scheme qualifies only when its key looks like a host or URL (contains `host`, `url`, `uri`, `endpoint`, `addr`, `server` or `dsn`). The URL keeps `user:` (`https://tun:$dbx-secret(password)@host/t.php`). A user-only userinfo (`ssh://git@host`) is not a secret and stays.
- `<url field>#<param>`: a secret-named query parameter of such a URL (`?access_token=$dbx-secret(access_token)`).
- When the same `<path>#<name>` occurs twice in a string, the second gets `[1]` appended, and so on, in the order: params or options, JDBC properties, userinfo, query parameters.

**Placeholder rule.** The secret part becomes `$dbx-secret(<suffix>)`, where `<suffix>` is the account part after `#` (`password`, `password[1]`, `javax.net.ssl.keyStorePassword`) with every byte outside `A-Z a-z 0-9 . _ - [ ]` written as `~XX` (two hex digits; `db password` becomes `db~20password`). The placeholder has no whitespace, quote, `&`, `;`, `=`, `@`, `/`, `?`, `#`, `:` or brace, so the text scans the same way with it in place. A value that already is a placeholder (bare or double-quoted) is never moved again, so splitting a blanked config finds nothing. When a later scan takes a value that spans a part an earlier scan already cut (`foo;token=a password=x`: the option scan cuts `x`, then the JDBC property `token` spans it), that part goes back into the value and is stored once (`#token` = `a password=x`), so no stored secret holds a placeholder that the split created. Hydrate replaces each placeholder with the item for `<path>#<suffix>` in one pass (a restored value is never scanned). A placeholder whose item is **missing stays in the text** and its account is returned by `hydrate_connection` / `hydrate_tunnel_profile` (`Result<Vec<String> /* missing accounts */, String>`): the driver gets a wrong value, nothing leaks, and the next save keeps the placeholder, so the secret can still be restored. By the same rule, a user's own text that happens to contain `$dbx-secret(...)` survives a save and load (it is reported as missing). The importer and the GPUI save path write the same placeholders (`secrets/connection.rs` `split_text`).

**Whole fields.** A secret-named field moves whole and is left `""`, a number is left `null`, an array `[]`. Hydrate fills such a blank slot from `<path>` (a number or array is parsed back from its JSON text); with no item it stays blank and is not reported (it may have been empty).

**`save_password`.** As in dbx-core (`storage.rs` `save_connections`, `persist_nacos_auth_secrets_in_tx`, `hydrate_nacos_auth_secret`), when `save_password` is false `password` and the live Nacos passwords (`auth.password` and `rnacosConsoleAuth.password` of kind `usernamePassword`) are dropped: blanked, never stored, and never read back by hydrate. `connection_accounts` still lists them, so a save can delete a stale item. MQ, MQTT and Cassandra secrets do not follow `save_password`.

**Unselected auth kind.** An MQ/Nacos/MQTT/Cassandra auth field that dbx-core ignores for the configured kind (for example `auth.token` while `auth.kind` is `basic`): the importer blanks it and counts it as stale; a GPUI save keeps it under `connection:<id>:external_config.<object>.<field>`, so the round trip is exact and switching the kind back restores it.

| Account | Value | Where dbx-core reads it |
|---|---|---|
| `connection:<connection id>:<key>` | Each non-empty `connection_secrets` row. `<key>` is the dbx-core secret key (`dbx_core::connection_secrets::*_KEY`): `password`, `transport_layers.<seg>.ssh_password` / `.ssh_key_passphrase` / `.proxy_password` / `.http_tunnel_token`, `ssh_tunnels.<seg>.*`, `ssh_password`, `ssh_key_passphrase`, `proxy_password`, `redis_sentinel_password`, `connection_string`, `init_script`, `mq.auth.token` / `.password` / `.api_key_value` / `.client_secret`, `mq.token_signing.key`, `nacos.auth.password`, `nacos.auth.rnacos_console_password`, `cassandra.tls.truststore_password` / `.keystore_password`. The account string is `dbx_core::connection_secrets::secret_account(id, key)`. | `Storage::load_connections` and `hydrate_*` |
| `connection:<id>:mqtt.auth.password` | MQTT `external_config.auth.password`. dbx-core storage never moves it out of `config_json`. | `mqtt/types.rs` `MqttAuth::Password` |
| `connection:<id>:<mq/nacos/cassandra key>` | A legacy inline copy in `external_config` that dbx-core still migrates (`hydrate_*`). As in dbx-core, the inline value wins over the row. | `Storage::hydrate_*` |
| `connection:<id>:external_config.extra.secretKey` (`.secret_key`) | RocketMQ secret key | `mq/adapters/rocketmq.rs` (`extra_str(extra, "secretKey")`) |
| `connection:<id>:external_config.extra.saslPassword` (`.sasl_password`) | Kafka SASL password | `mq/adapters/kafka.rs` (`extra_str(extra, "saslPassword")`) |
| `connection:<id>:external_config.extra.password` | RabbitMQ password | `mq/adapters/rabbitmq.rs` (`extra_str(extra, "password")`) |
| `connection:<id>:external_config.extra.properties.<property>` | A Kafka/RabbitMQ client property that is a secret: a secret-named property (`ssl.key.password`, ...), a `*jaas.config` with any secret-named option (`password=`, `clientSecret=`, `client_secret=`, ...), or `*user.info`. The value is moved whole. | `extra.properties`, passed as is to the Java agent |
| `connection:<id>:<path>` | Anywhere in `config_json`, under a secret-like name (see below): a non-empty string, a number (left as `null`), or an array of strings/numbers (JSON text; left as `[]`). This includes `external_config.<object>.<field>` for DB types dbx-core does not scrub. | The type's driver |
| `connection:<id>:url_params#<param>`, `connection:<id>:agent_java_options[i]#<name>`, `connection:<id>:host#password`, `connection:<id>:external_config.adminUrl#password`, `connection:<id>:<path>#<name>` | The secret part of a free-text field (see above) | the JDBC URL builder (`url_params`), the Java agent launch (`agent_java_options`), the driver (`host`), the MQ admin client (`adminUrl`) |
| `tunnel_profile:<profile id>:<path>` | `password`, `key_passphrase` (SSH), `password` (proxy), `token` (HTTP tunnel), any other secret-named field, and `url#password` (an HTTP tunnel URL with `user:pass@`) | `Storage::load_tunnel_profiles` |
| `ai_config:<id>:<field>` | `ai_configs` row: `apiKey`; `customHeaders` and each `<cli>CliEnv` map (JSON object text, only when non-empty); `proxyUrl#password` / `endpoint#password` (the `user:pass@` part only); any other secret-named field (`<path>`) | `ai.rs` `AiConfig` |
| `ai_config:legacy:<field>` | The same fields, from the single-row `ai_config` table | `Storage::load_ai_config` |
| `ai_provider_config:<provider>:<field>` | The same fields, from `ai_provider_configs` | `Storage::load_ai_provider_configs` |
| `app_settings:local_device_secret` | The key that encrypts the next two blobs | `cloud_sync.rs` |
| `app_settings:webdav_passwords` | JSON text of the `{ account: EncryptedSecretsBlob }` map: WebDAV password and snippet tokens | `cloud_sync.rs` `resolve_webdav_password`, `resolve_snippet_token` |
| `app_settings:webdav_sync_secrets_passphrase` | JSON text of the encrypted passphrase blob | `cloud_sync.rs` `resolve_webdav_sync_secrets_passphrase` |
| `app_settings:password_hash` | The dbx-web app-lock hash | `dbx-web` `auth.rs` |
| `app_settings:dbx-webdav-endpoint#password` | The password of a `user:pass@` WebDAV endpoint in localStorage `dbx-webdav-endpoint`. The importer writes the endpoint to `ui:dbx-webdav-endpoint` with the user kept and the password removed. | `webdavStore` endpoint setting |
| `app_settings:<path>` | Any other secret-named field in `app_settings` | none known today |

**Secret-like name.** A field name, case-insensitive with punctuation removed, that contains `password`, `passwd`, `secret`, `passphrase` or `credential`, or that equals `token`, `accesstoken`, `refreshtoken`, `sessiontoken`, `authtoken`, `bearertoken`, `apitoken`, `apikey`, `privatekey`, `accesskeysecret`, `pwd`, `auth`, `authorization`, `jwt` or `cookie`. The last five come from dbx-core `backend_error.rs` `sensitive_key_name`; its identifier names (`user`, `username`, `uid`, `key`, `accesskey`, `session`) are not treated as secrets. An `auth` object (MQ/MQTT/Nacos auth) is walked into, not moved. Names ending in `path` (file locations) are not secrets. `accessKey` (the RocketMQ access key id) stays in `config_json`.

**Not moved.** Some inline copies are never read by dbx-core: top-level `password`, `redis_sentinel_password`, `connection_string`, `init_script`, `transport_layers[]`/`ssh_tunnels[]` secrets, and auth fields that do not belong to the configured auth kind. `load_connections` always overwrites them from `connection_secrets`. They are blanked and counted as "stale inline copies scrubbed". This applies to the importer only (the `connection_secrets` rows are the truth there); a GPUI save (`split_connection`) moves the top-level and transport-layer secrets under their dbx-core keys (`connection:<id>:password`, `connection:<id>:transport_layers.<seg>.ssh_password`, ...).

## Phases that read these accounts

- **Connections:** `connection:*`, `tunnel_profile:*`.
- **AI:** `ai_config:*`, `ai_provider_config:*`.
- **WebDAV / snippet sync:** `app_settings:local_device_secret`, `app_settings:webdav_passwords`, `app_settings:webdav_sync_secrets_passphrase`. Decrypt the blobs with `local_device_secret`, or re-store the plaintext values under new accounts and document them here.
