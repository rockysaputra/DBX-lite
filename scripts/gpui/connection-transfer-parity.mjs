#!/usr/bin/env node
// Records Vue's connection import/export behaviour (plan P2.8 Task 10, Ruling R7) as replayable
// cases for crates/dbx-gpui/tests/connection_transfer.rs:
// - lib/backend/configCrypto.ts: PBKDF2-SHA256 (100,000) + AES-256-GCM. `encryptConfig` runs with a
//   fixed salt and IV injected through `crypto.getRandomValues`, plus one sample with real random
//   bytes (the Rust side must decrypt it), and the wrong-passphrase error.
// - lib/imports/{navicatImport,dbeaverImport,datagripImport}.ts on synthetic inputs (fake hosts,
//   passwords "test-pass-N"); Navicat passwords and the DBeaver credentials file are encrypted here
//   with the importers' own fixed keys. `uuid()` is a counter, XML goes through happy-dom's DOMParser
//   (the environment the Vue specs run in).
// - lib/connection/connectionConfigTransfer.ts (bundle, snapshot, parse, select) and the
//   connectionStore.ts export/import flows around them (`exportConnectionsToFile`,
//   `readImportFile`, `parseConnectionsImport`), ported here with their source hashed.
// - lib/connection/connectionUrlBuilder.ts (Copy Connection Info), lib/database/visibleDatabases.ts,
//   components/sidebar/visibleSchemasDialogState.ts, the table-name filter helpers,
//   lib/editor/queryEditorTableDrop.ts.
// - `specCalls`: every call the Vue specs of those modules make, with the real output.
// No real user file is read.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/connection-transfer-parity.mjs [--check]
import { webcrypto } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { ROOT, SRC, evalSfcDeclaration, importVue, installLocalStorage, sfcDeclaration, sfcScript, sha256, stubModules } from "./parity-harness.mjs";
import { groupSpecCalls, installSpecRecorder, runSpecs, toFixtureValue, writeOrCheckCompact } from "./spec-recorder.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/connection-transfer-parity.json");
const SCRIPT = "scripts/gpui/connection-transfer-parity.mjs";

const RECORDED = {
  "lib/backend/configCrypto.ts": ["isEncryptedConfig"],
  "lib/imports/navicatImport.ts": ["parseNavicatConnections"],
  "lib/imports/dbeaverImport.ts": ["isDbeaverImportPayload", "parseDbeaverImport", "parseDbeaverConnections"],
  "lib/imports/datagripImport.ts": ["isDataGripImportPayload", "parseDataGripImport", "parseDataGripConnections", "matchDataGripImportFiles", "getDataGripUuidMap", "datagripKeychainService"],
  "lib/connection/connectionConfigTransfer.ts": ["selectedConnectionIdSet", "filterConnectionsByIds", "filterSidebarLayoutByConnectionIds", "referencedTunnelProfileIds", "filterTunnelProfilesByIds", "snapshotConnectionsForExport", "buildConnectionConfigBundle", "parseConnectionConfigObject", "selectConnectionConfigBundle"],
  "lib/connection/connectionUrlBuilder.ts": ["connectionSupportsUrlCopy", "connectionUrlCopyFormats", "buildConnectionUrlCopy"],
  "lib/database/visibleDatabases.ts": ["visibleDatabaseFilterIsEnabled", "visibleDatabasePatternRegExp", "visibleDatabasePatternsAreEnabled", "parseVisibleDatabasePatternsInput", "databaseNameMatchesVisiblePatterns", "canSaveVisibleDatabaseSelection", "filterVisibleDatabaseNames", "normalizeVisibleDatabaseSelection", "isSystemDatabaseName", "isSystemSchemaName", "filterDatabaseNamesForConnection", "filterDatabaseNamesForVisiblePicker", "filterSchemaNamesForVisiblePicker", "connectionUsesVisibleSchemaFilter", "visibleSchemaFilterIsEnabled", "filterSchemaNamesForConnection", "normalizeVisibleSchemaSelection", "buildDraftVisibleSchemasConnectionId"],
  "components/sidebar/visibleSchemasDialogState.ts": ["initialVisibleSchemaSelection", "selectVisibleSchemas", "addVisibleSchemas", "resolveVisibleSchemaSaveAction"],
  "lib/editor/queryEditorTableDrop.ts": ["createTableReferencePayload", "createMultiTableReferencePayload", "createColumnReferencePayload", "serializeTableReferencePayload", "parseTableReferencePayload", "hasTableReferencePayloadType", "tableReferenceInsertText"],
};

const SPECS = [
  "lib/__tests__/imports/navicatImport.spec.ts",
  "lib/__tests__/imports/dbeaverImport.spec.ts",
  "lib/__tests__/imports/datagripImport.spec.ts",
  "lib/__tests__/imports/jdbcxImport.spec.ts",
  "lib/connection/connectionConfigTransfer.spec.ts",
  "lib/__tests__/connection/connectionUrlBuilder.spec.ts",
  "lib/__tests__/connection/connectionUrl.cloudberry.spec.ts",
  "lib/__tests__/connection/connectionUrl.dameng.spec.ts",
  "lib/__tests__/connection/connectionUrl.dremio.spec.ts",
  "lib/__tests__/connection/connectionUrl.easysearch.spec.ts",
  "lib/__tests__/connection/connectionUrl.meilisearch.spec.ts",
  "lib/__tests__/connection/connectionUrl.opentenbase.spec.ts",
  "lib/__tests__/connection/connectionUrl.victoriametrics.spec.ts",
  "lib/__tests__/connection/connectionUrl.zookeeper.spec.ts",
  "lib/__tests__/database/visibleDatabases.spec.ts",
  "components/sidebar/__tests__/visibleSchemasDialogState.spec.ts",
  "lib/__tests__/editor/queryEditorTableDrop.spec.ts",
];

const RANDOM_SAMPLE_PASSPHRASE = "test-pass-random";
const RANDOM_SAMPLE_PAYLOAD = {
  format: "dbx-encrypted",
  version: 1,
  salt: "ETbfSkF6Lg7guKRNIBAMzQ==",
  iv: "jBQ31WOR+bOUhalv",
  data: "eLwU0buyts0NaoT1rP1MmJuo1eA1+ai1wgObIfLF62y+Yd/ZalWG9XzPage1xTwFRBch7EpQerF59nZHTaANz4PRL0vZ6GRIeJpbNwyI2UVtO5FIDJAKeBt6rIVrJSzXbTyePYCQbBqz5pcZ2EnQkIhdRRkgy+sNipuz4DLjocoHr+sPcDZSeiFQ+KKy6Mt53eRcPXP8mOHZMuLWP3jotG5ZUq1dqyL+SRyr/kqBpJrVZs18PNktZyD6jwSxaQ==",
};

const b64 = (bytes) => Buffer.from(bytes).toString("base64");
const bytesOf = (seed, length) => Uint8Array.from({ length }, (_, i) => (seed * 31 + i * 7) & 0xff);

/** `crypto.getRandomValues` fills from `queue` while it has entries, else real random bytes. */
function installCrypto() {
  const queue = [];
  const fake = {
    subtle: webcrypto.subtle,
    randomUUID: () => webcrypto.randomUUID(),
    getRandomValues(array) {
      const next = queue.shift();
      if (!next) return webcrypto.getRandomValues(array);
      if (next.length !== array.length) throw new Error(`fixed random bytes: wanted ${array.length}, queued ${next.length}`);
      array.set(next);
      return array;
    },
  };
  Object.defineProperty(globalThis, "crypto", { value: fake, configurable: true, writable: true });
  return queue;
}

async function aesCbcEncrypt(key, iv, plaintext) {
  const k = await webcrypto.subtle.importKey("raw", key, { name: "AES-CBC" }, false, ["encrypt"]);
  return new Uint8Array(await webcrypto.subtle.encrypt({ name: "AES-CBC", iv }, k, new TextEncoder().encode(plaintext)));
}
/** Navicat .ncx password: AES-128-CBC with the fixed key and IV of navicatImport.ts:97-98, upper hex. */
const navicatPassword = async (value) => Buffer.from(await aesCbcEncrypt(new TextEncoder().encode("libcckeylibcckey"), new TextEncoder().encode("libcciv libcciv "), value)).toString("hex").toUpperCase();
/** DBeaver credentials-config.json: IV (16 bytes) + AES-128-CBC with dbeaverImport.ts:38's key. */
const DBEAVER_KEY = new Uint8Array([186, 187, 74, 159, 119, 74, 184, 83, 201, 108, 45, 101, 61, 254, 84, 74]);
const dbeaverCredentials = async (json) => {
  const iv = bytesOf(5, 16);
  return b64([...iv, ...(await aesCbcEncrypt(DBEAVER_KEY, iv, JSON.stringify(json)))]);
};

// ------------------------------------------------------------------ synthetic connections
const CONNECTIONS = [
  { id: "c-pg", name: "Local PG", db_type: "postgres", host: "127.0.0.1", port: 5432, username: "app", password: "test-pass-1", database: "appdb", ssl: false, connect_timeout_inherit: true, query_timeout_inherit: true },
  { id: "c-my", name: "MySQL dev", db_type: "mysql", host: "mysql.example.test", port: 3306, username: "root", password: "test-pass-2", database: "shop", url_params: "useSSL=false&serverTimezone=UTC", connect_timeout_secs: 12, connect_timeout_inherit: false, query_timeout_secs: 90, query_timeout_inherit: false },
  { id: "c-ms", name: "SQL Server", db_type: "sqlserver", host: "mssql.example.test", port: 1433, username: "sa", password: "test-pass-3", database: "master", transport_layers: [{ type: "ssh", id: "layer-1", profile_id: "tp-ssh", host: "", port: 22, user: "", password: "" }] },
  { id: "c-ora", name: "Oracle", db_type: "oracle", host: "ora.example.test", port: 1521, username: "system", password: "test-pass-4", database: "ORCLPDB1", oracle_connection_type: "service_name" },
  { id: "c-lite", name: "SQLite file", db_type: "sqlite", host: "/tmp/dbx-fixture/app.sqlite", port: 0, username: "", password: "" },
  { id: "c-redis", name: "Redis", db_type: "redis", host: "redis.example.test", port: 6379, username: "", password: "test-pass-5", database: "0" },
  { id: "c-mongo", name: "Mongo", db_type: "mongodb", host: "mongo.example.test", port: 27017, username: "mongo", password: "p@ss:w/d-test-6", database: "admin" },
  { id: "c-ch", name: "ClickHouse", db_type: "clickhouse", host: "ch.example.test", port: 8123, username: "default", password: "", database: "default", ssl: true },
  { id: "c-maria", name: "MariaDB", db_type: "mysql", driver_profile: "mariadb", host: "maria.example.test", port: 3307, username: "u", password: "test-pass-7", database: "" },
  { id: "c-duck", name: "DuckDB", db_type: "duckdb", host: "/tmp/dbx-fixture/a.duckdb", port: 0, username: "", password: "" },
  { id: "c-dm", name: "Dameng", db_type: "dameng", host: "dm.example.test", port: 5236, username: "SYSDBA", password: "test-pass-8", database: "DAMENG" },
  { id: "c-proxy", name: "PG via proxy", db_type: "postgres", host: "10.0.0.5", port: 5433, username: "ro", password: "test-pass-9", database: "reports", transport_layers: [{ type: "proxy", id: "layer-2", profile_id: "tp-proxy", proxy_type: "socks5", host: "", port: 1080 }] },
];
const TUNNEL_PROFILES = [
  { type: "ssh", id: "tp-ssh", name: "Bastion", host: "bastion.example.test", port: 22, user: "jump", auth_method: "password", password: "test-pass-ssh" },
  { type: "proxy", id: "tp-proxy", name: "SOCKS", proxy_type: "socks5", host: "proxy.example.test", port: 1080, username: "p", password: "test-pass-proxy" },
  { type: "ssh", id: "tp-unused", name: "Unused", host: "unused.example.test", port: 22, user: "x", auth_method: "key", private_key_path: "/tmp/dbx-fixture/id_test" },
];
const LAYOUT = {
  groups: [
    { id: "g-prod", name: "Production", collapsed: false },
    { id: "g-local", name: "Local", collapsed: true },
    { id: "g-empty", name: "Empty", collapsed: false },
  ],
  order: [
    { type: "group", id: "g-prod", children: [{ type: "connection", id: "c-ms" }, { type: "connection", id: "c-ora" }, { type: "group", id: "g-empty", children: [] }] },
    { type: "group", id: "g-local", children: [{ type: "connection", id: "c-pg" }, { type: "connection", id: "c-lite" }] },
    { type: "connection", id: "c-my" },
    { type: "connection", id: "c-redis" },
  ],
};

export async function buildFixture() {
  installLocalStorage();
  const randomQueue = installCrypto();
  let uuidCounter = 0;
  globalThis.__parity.handlers["lib/common/utils.ts"] = { uuid: () => `uuid-${String(++uuidCounter).padStart(4, "0")}` };
  stubModules({ "lib/common/utils.ts": { names: ["uuid"], keep: true } });
  installSpecRecorder(RECORDED);
  const { Window } = await import("happy-dom");
  const window = new Window();
  globalThis.DOMParser = window.DOMParser;

  const cryptoMod = await importVue("lib/backend/configCrypto.ts");
  const navicat = await importVue("lib/imports/navicatImport.ts");
  const dbeaver = await importVue("lib/imports/dbeaverImport.ts");
  const datagrip = await importVue("lib/imports/datagripImport.ts");
  const transfer = await importVue("lib/connection/connectionConfigTransfer.ts");
  const urlBuilder = await importVue("lib/connection/connectionUrlBuilder.ts");
  const visible = await importVue("lib/database/visibleDatabases.ts");
  const schemasDialog = await importVue("components/sidebar/visibleSchemasDialogState.ts");
  const tableDrop = await importVue("lib/editor/queryEditorTableDrop.ts");
  const { DATABASE_TYPES } = await importVue("types/generated/databaseTypes.ts");
  const { default: en } = await importVue("i18n/locales/en.ts");

  // ------------------------------------------------------------ config crypto
  const PLAINTEXTS = [
    ["empty bundle", JSON.stringify({ connections: [] })],
    ["one connection", JSON.stringify({ connections: [CONNECTIONS[0]] })],
    ["unicode", JSON.stringify({ connections: [{ ...CONNECTIONS[1], name: "数据库 ünïcode" }] })],
    ["full bundle", JSON.stringify(transfer.buildConnectionConfigBundle(CONNECTIONS, LAYOUT, TUNNEL_PROFILES))],
  ];
  const PASSPHRASES = ["test-pass-1", "correct horse battery staple", "密码-test", "a"];
  const encrypt = [];
  let seed = 1;
  for (const [name, json] of PLAINTEXTS) {
    for (const passphrase of PASSPHRASES.slice(0, name === "full bundle" ? 1 : 2)) {
      const salt = bytesOf(seed++, 16);
      const iv = bytesOf(seed++, 12);
      randomQueue.push(salt, iv);
      const payload = await cryptoMod.encryptConfig(json, passphrase);
      const roundTrip = await cryptoMod.decryptConfig(payload, passphrase);
      if (roundTrip !== json) throw new Error("configCrypto round trip failed");
      encrypt.push({ name, json, passphrase, salt: b64(salt), iv: b64(iv), payload });
    }
  }
  // A real random sample: produced once by Vue's `encryptConfig` with real random salt and IV
  // (kept here so the fixture stays deterministic) and checked against Vue's `decryptConfig` on
  // every run. The Rust port must decrypt Vue output it did not seed.
  const randomJson = JSON.stringify({ connections: [{ id: "c-rand", name: "Random sample", db_type: "postgres", host: "127.0.0.1", port: 5432, username: "app", password: RANDOM_SAMPLE_PASSPHRASE, database: "appdb" }] });
  if ((await cryptoMod.decryptConfig(RANDOM_SAMPLE_PAYLOAD, RANDOM_SAMPLE_PASSPHRASE)) !== randomJson) throw new Error("the recorded random configCrypto sample no longer decrypts with Vue's decryptConfig");
  const randomSample = { json: randomJson, passphrase: RANDOM_SAMPLE_PASSPHRASE, payload: RANDOM_SAMPLE_PAYLOAD };
  const wrong = [];
  for (const passphrase of ["test-pass-wrong", "", "TEST-PASS-1"]) {
    let error = null;
    try {
      await cryptoMod.decryptConfig(encrypt[2].payload, passphrase);
    } catch (e) {
      error = e.message;
    }
    wrong.push({ payload: encrypt[2].payload, passphrase, error });
  }
  const corrupt = { ...encrypt[2].payload, data: encrypt[2].payload.data.replace(/^./, (c) => (c === "A" ? "B" : "A")) };
  let corruptError = null;
  try {
    await cryptoMod.decryptConfig(corrupt, encrypt[2].passphrase);
  } catch (e) {
    corruptError = e.message;
  }
  wrong.push({ payload: corrupt, passphrase: encrypt[2].passphrase, error: corruptError });
  const isEncrypted = [encrypt[0].payload, { ...encrypt[0].payload, version: 2 }, { ...encrypt[0].payload, format: "dbx-config" }, { format: "dbx-encrypted", version: 1, salt: 1, iv: "a", data: "b" }, { connections: [] }, [], null, "dbx-encrypted", { format: "dbx-encrypted", version: 1, salt: "", iv: "", data: "" }].map((value) => ({ value, encrypted: cryptoMod.isEncryptedConfig(value) }));

  // ------------------------------------------------------------ bundle and export
  const timeouts = { connectTimeoutSecs: () => 30, queryTimeoutSecs: () => 600 };
  const bundle = [];
  for (const [name, selected] of [["all", undefined], ["empty selection", []], ["pg + mssql", ["c-pg", "c-ms"]], ["proxy only", ["c-proxy"]], ["unknown id", ["nope"]], ["duplicates and blanks", ["c-my", "c-my", ""]], ["grouped pair", ["c-ora", "c-lite"]]]) {
    for (const layout of [LAYOUT, null]) {
      const snapshot = transfer.snapshotConnectionsForExport(CONNECTIONS, timeouts);
      const exportData = transfer.buildConnectionConfigBundle(snapshot, layout, TUNNEL_PROFILES, selected);
      bundle.push({ name: `${name}${layout ? "" : " (no layout)"}`, selected: selected ?? null, layout, snapshotTimeouts: { connect: 30, query: 600 }, bundle: exportData, plaintextFile: JSON.stringify(exportData, null, 2), encryptedJson: JSON.stringify(exportData) });
    }
  }
  const snapshot = transfer.snapshotConnectionsForExport(CONNECTIONS, timeouts).map((c) => ({ id: c.id, connect_timeout_secs: c.connect_timeout_secs ?? null, query_timeout_secs: c.query_timeout_secs ?? null }));
  const parseObject = [[...CONNECTIONS.slice(0, 2)], { format: "dbx-config", version: 1, connections: [CONNECTIONS[0]] }, { connections: [CONNECTIONS[0]], layout: LAYOUT, tunnelProfiles: TUNNEL_PROFILES }, { connections: [CONNECTIONS[0]], layout: { groups: [] } }, { connections: [CONNECTIONS[0]], tunnelProfiles: "x" }, { connections: "x" }, {}, null, 42, "text"].map((value) => ({ value, bundle: transfer.parseConnectionConfigObject(value) }));
  const fullBundle = transfer.buildConnectionConfigBundle(CONNECTIONS, LAYOUT, TUNNEL_PROFILES);
  const selectBundle = [undefined, [], ["c-pg"], ["c-ms", "c-proxy"], ["c-ora", "c-lite", "c-redis"]].map((ids) => ({ selected: ids ?? null, bundle: transfer.selectConnectionConfigBundle(fullBundle, ids) }));

  // ------------------------------------------------------------ importers
  const ncx = async (rows) => `<?xml version="1.0" encoding="UTF-8"?>\n<Connections Ver="1.5">\n${(await Promise.all(rows.map(async (r) => (typeof r === "function" ? r() : r)))).join("\n")}\n</Connections>`;
  const NAVICAT_INPUTS = [
    ["mysql with password", await ncx([`  <Connection ConnectionName="mysql-test" ConnType="MYSQL" Host="mysql.example.test" Port="3306" UserName="root" Password="${await navicatPassword("test-pass-1")}" Database="shop" />`])],
    ["postgres + ssh password", await ncx([`  <Connection ConnectionName="pg-ssh" ConnType="POSTGRESQL" Host="db.internal" Port="5432" UserName="app" Password="${await navicatPassword("test-pass-2")}" Database="appdb" SSH="true" SSH_Host="bastion.example.test" SSH_Port="2222" SSH_UserName="jump" SSH_AuthenMethod="PASSWORD" SSH_Password="${await navicatPassword("test-pass-ssh")}" />`])],
    ["ssh public key", await ncx([`  <Connection ConnectionName="pg-key" ConnType="POSTGRESQL" Host="db.internal" Port="5432" UserName="app" SSH="true" SSH_Host="bastion.example.test" SSH_UserName="jump" SSH_AuthenMethod="PUBLICKEY" SSH_PrivateKey="/tmp/dbx-fixture/id_test" SSH_Passphrase="${await navicatPassword("test-pass-key")}" />`])],
    ["sqlserver, oracle, sqlite", await ncx([`  <Connection ConnectionName="mssql" ConnType="SQLSERVER" Host="mssql.example.test" Port="1433" UserName="sa" Password="${await navicatPassword("test-pass-3")}" />`, `  <Connection ConnectionName="ora" ConnType="ORACLE" Host="ora.example.test" Port="1521" UserName="system" Password="${await navicatPassword("test-pass-4")}" ServiceName="ORCLPDB1" />`, `  <Connection ConnectionName="lite" ConnType="SQLITE" DatabaseFile="/tmp/dbx-fixture/app.sqlite" />`])],
    ["redis and mongodb", await ncx([`  <Connection ConnectionName="redis" ConnType="REDIS" Host="redis.example.test" Port="6380" Password="${await navicatPassword("test-pass-5")}" />`, `  <Connection ConnectionName="mongo" ConnType="MONGODB" Host="mongo.example.test" Port="27017" UserName="mongo" Password="${await navicatPassword("p@ss:w/d-test-6")}" AuthSource="admin" />`])],
    ["mariadb, empty password, odd port", await ncx([`  <Connection ConnectionName="maria" ConnType="MARIADB" Host="maria.example.test" Port="99999" UserName="u" Password="" />`])],
    ["unicode name, bad hex password", await ncx([`  <Connection ConnectionName="生产库 ü" ConnType="MYSQL" Host="h.example.test" Port="3306" UserName="u" Password="ZZNOTHEX" />`])],
    ["unknown type", await ncx([`  <Connection ConnectionName="weird" ConnType="SOMETHING" Host="h.example.test" />`])],
    ["empty", `<?xml version="1.0"?><Connections></Connections>`],
  ];
  const navicatCases = [];
  for (const [name, content] of NAVICAT_INPUTS) {
    uuidCounter = 0;
    let connections = null;
    let error = null;
    try {
      connections = await navicat.parseNavicatConnections(content);
    } catch (e) {
      error = e.message;
    }
    navicatCases.push({ name, content, connections, error });
  }

  const dbeaverPayload = (dataSources, credentialsBase64) => JSON.stringify({ format: "dbeaver-import", dataSources: JSON.stringify(dataSources), ...(credentialsBase64 !== undefined ? { credentialsBase64 } : {}) });
  const DBEAVER_SOURCES = {
    folders: { Production: {}, "Production/EU": { parent: "Production" }, Local: {} },
    connections: {
      "mysql-1": { provider: "mysql", driver: "mysql8", name: "MySQL dev", folder: "Production/EU", configuration: { host: "mysql.example.test", port: "3306", database: "shop", url: "jdbc:mysql://mysql.example.test:3306/shop", auth_model: "native" } },
      "pg-1": { provider: "postgresql", driver: "postgres-jdbc", name: "Local PG", folder: "Local", configuration: { host: "127.0.0.1", port: "5432", database: "appdb", "handler-config": {} } },
      "lite-1": { provider: "sqlite", driver: "sqlite_jdbc", name: "SQLite file", configuration: { url: "jdbc:sqlite:/tmp/dbx-fixture/app.sqlite", database: "/tmp/dbx-fixture/app.sqlite" } },
      "ms-1": { provider: "sqlserver", driver: "microsoft", name: "SQL Server", configuration: { host: "mssql.example.test", port: "1433", database: "master" } },
      "ora-1": { provider: "oracle", driver: "oracle_thin", name: "Oracle", configuration: { host: "ora.example.test", port: "1521", database: "ORCLPDB1", "provider-properties": { "@dbeaver-sid-service@": "SERVICE" } } },
      "ch-1": { provider: "clickhouse", driver: "com_clickhouse", name: "ClickHouse", configuration: { host: "ch.example.test", port: "8123", database: "default" } },
    },
  };
  const DBEAVER_CREDENTIALS = { "mysql-1": { "#connection": { user: "root", password: "test-pass-1" } }, "pg-1": { "#connection": { user: "app", password: "test-pass-2" } }, "ms-1": { "#connection": { user: "sa" } } };
  const DBEAVER_INPUTS = [
    ["with credentials file", dbeaverPayload(DBEAVER_SOURCES, await dbeaverCredentials(DBEAVER_CREDENTIALS))],
    ["without credentials file", dbeaverPayload(DBEAVER_SOURCES)],
    ["empty credentials", dbeaverPayload(DBEAVER_SOURCES, "")],
    ["corrupt credentials", dbeaverPayload(DBEAVER_SOURCES, b64(bytesOf(9, 48)))],
    ["no folders", dbeaverPayload({ connections: { "pg-1": DBEAVER_SOURCES.connections["pg-1"] } }, await dbeaverCredentials(DBEAVER_CREDENTIALS))],
    ["empty connections", dbeaverPayload({ connections: {} })],
  ];
  const dbeaverCases = [];
  for (const [name, content] of DBEAVER_INPUTS) {
    uuidCounter = 0;
    let result = null;
    let error = null;
    try {
      result = await dbeaver.parseDbeaverImport(content);
    } catch (e) {
      error = e.message;
    }
    dbeaverCases.push({ name, content, isPayload: dbeaver.isDbeaverImportPayload(content), result, error });
  }
  const dbeaverDetect = ["{}", '{"format":"dbeaver-import"}', '{"format":"datagrip-import"}', "not json", "<xml/>", JSON.stringify({ connections: [] })].map((content) => ({ content, dbeaver: dbeaver.isDbeaverImportPayload(content), datagrip: datagrip.isDataGripImportPayload(content) }));

  const dg = (body) => `<?xml version="1.0" encoding="UTF-8"?>\n<project version="4">\n  <component name="DataSourceManagerImpl" format="xml" multifile-model="true">\n${body}\n  </component>\n</project>`;
  const dgLocal = (body) => `<?xml version="1.0" encoding="UTF-8"?>\n<project version="4">\n  <component name="dataSourceStorageLocal">\n${body}\n  </component>\n</project>`;
  const DATAGRIP_INPUTS = [
    ["postgres + mysql with local users", dg(`    <data-source source="LOCAL" name="Local PG" uuid="dg-pg-1">\n      <driver-ref>postgresql</driver-ref>\n      <jdbc-driver>org.postgresql.Driver</jdbc-driver>\n      <jdbc-url>jdbc:postgresql://127.0.0.1:5432/appdb</jdbc-url>\n      <group>Local</group>\n    </data-source>\n    <data-source source="LOCAL" name="MySQL dev" uuid="dg-my-1">\n      <driver-ref>mysql.8</driver-ref>\n      <jdbc-url>jdbc:mysql://mysql.example.test:3306/shop</jdbc-url>\n      <group>Production/EU</group>\n    </data-source>`), dgLocal(`    <data-source name="Local PG" uuid="dg-pg-1">\n      <user-name>app</user-name>\n    </data-source>\n    <data-source name="MySQL dev" uuid="dg-my-1">\n      <user-name>root</user-name>\n    </data-source>`), ""],
    ["sqlserver, oracle, sqlite, no local", dg(`    <data-source name="SQL Server" uuid="dg-ms-1">\n      <driver-ref>sqlserver.ms</driver-ref>\n      <jdbc-url>jdbc:sqlserver://mssql.example.test:1433;databaseName=master</jdbc-url>\n    </data-source>\n    <data-source name="Oracle" uuid="dg-ora-1">\n      <driver-ref>oracle</driver-ref>\n      <jdbc-url>jdbc:oracle:thin:@//ora.example.test:1521/ORCLPDB1</jdbc-url>\n    </data-source>\n    <data-source name="SQLite file" uuid="dg-lite-1">\n      <driver-ref>sqlite.xerial</driver-ref>\n      <jdbc-url>jdbc:sqlite:/tmp/dbx-fixture/app.sqlite</jdbc-url>\n    </data-source>`), undefined, undefined],
    ["clickhouse with ssh in local", dg(`    <data-source name="ClickHouse" uuid="dg-ch-1">\n      <driver-ref>clickhouse</driver-ref>\n      <jdbc-url>jdbc:clickhouse://ch.example.test:8123/default</jdbc-url>\n    </data-source>`), dgLocal(`    <data-source name="ClickHouse" uuid="dg-ch-1">\n      <user-name>default</user-name>\n      <ssh-properties>\n        <enabled>true</enabled>\n        <ssh-config-id>ssh-1</ssh-config-id>\n      </ssh-properties>\n    </data-source>`), undefined],
    ["empty", dg(""), undefined, undefined],
  ];
  const datagripCases = [];
  for (const [name, dataSources, dataSourcesLocal, dbForestConfig] of DATAGRIP_INPUTS) {
    uuidCounter = 0;
    const payload = { format: "datagrip-import", dataSources, ...(dataSourcesLocal !== undefined ? { dataSourcesLocal } : {}), ...(dbForestConfig !== undefined ? { dbForestConfig } : {}) };
    let result = null;
    let error = null;
    try {
      result = datagrip.parseDataGripImport(payload);
    } catch (e) {
      error = e.message;
    }
    datagripCases.push({ name, payload, content: JSON.stringify(payload), isPayload: datagrip.isDataGripImportPayload(JSON.stringify(payload)), result, error, uuidMap: [...datagrip.getDataGripUuidMap(payload).entries()] });
  }
  const datagripFiles = [["/x/.idea/dataSources.xml"], ["/x/.idea/dataSources.xml", "/x/.idea/dataSources.local.xml", "/x/db-forest-config.xml"], ["C:\\x\\dataSources.local.xml"], ["/x/DATASOURCES.XML"], [], ["/x/other.xml"]].map((paths) => {
    try {
      return { paths, picked: datagrip.matchDataGripImportFiles(paths), error: null };
    } catch (e) {
      return { paths, picked: null, error: e.code ?? e.message };
    }
  });
  const keychainService = ["dg-pg-1", "", "a b"].map((uuid) => ({ uuid, service: datagrip.datagripKeychainService(uuid) }));

  // ------------------------------------------------------------ import dispatch (connectionStore.ts)
  // `readImportFile` (CS:8742) decides `encrypted`; `parseConnectionsImport` (CS:8786) dispatches.
  const cs = readFileSync(join(SRC, "stores/connectionStore.ts"), "utf8");
  const dispatchSources = ["readImportFile", "parseConnectionsImport", "exportConnectionsToFile", "applyConnectionsImport", "readDbeaverImportFile", "readDataGripImportFile", "siblingCredentialsPath", "tableNameFilterScopeKey", "schemaCacheKey"].map((n) => [n, sfcDeclaration(cs, n, "connectionStore.ts")]);
  const readEncrypted = (content) => (content.trimStart().startsWith("<") ? false : cryptoMod.isEncryptedConfig(JSON.parse(content)));
  const parseImport = async (content, passphrase) => {
    if (!passphrase && content.trimStart().startsWith("<")) return { kind: "navicat", bundle: { connections: await navicat.parseNavicatConnections(content) } };
    if (!passphrase) {
      if (datagrip.isDataGripImportPayload(content)) {
        const r = datagrip.parseDataGripImport(JSON.parse(content));
        return { kind: "datagrip", bundle: { connections: r.connections, layout: r.layout } };
      }
      if (dbeaver.isDbeaverImportPayload(content)) {
        const r = await dbeaver.parseDbeaverImport(content);
        return { kind: "dbeaver", bundle: { connections: r.connections, layout: r.layout } };
      }
      return { kind: "dbx", bundle: transfer.parseConnectionConfigObject(JSON.parse(content)) };
    }
    const json = await cryptoMod.decryptConfig(JSON.parse(content), passphrase);
    return { kind: "dbx-encrypted", bundle: transfer.parseConnectionConfigObject(JSON.parse(json)) };
  };
  const IMPORT_INPUTS = [
    ["dbx plain bundle", JSON.stringify(fullBundle, null, 2), null],
    ["dbx plain array", JSON.stringify(CONNECTIONS.slice(0, 2)), null],
    ["dbx legacy format", JSON.stringify({ format: "dbx-config", version: 1, connections: [CONNECTIONS[0]] }), null],
    ["dbx encrypted", JSON.stringify(encrypt[2].payload, null, 2), encrypt[2].passphrase],
    ["dbx encrypted full", JSON.stringify(encrypt.at(-1).payload, null, 2), encrypt.at(-1).passphrase],
    ["dbx encrypted wrong passphrase", JSON.stringify(encrypt[2].payload), "test-pass-wrong"],
    ["navicat", NAVICAT_INPUTS[0][1], null],
    ["navicat with leading whitespace", `\n  ${NAVICAT_INPUTS[3][1]}`, null],
    ["dbeaver", DBEAVER_INPUTS[0][1], null],
    ["datagrip", datagripCases[0].content, null],
    ["unknown json object", JSON.stringify({ hello: "world" }), null],
  ];
  const importDispatch = [];
  for (const [name, content, passphrase] of IMPORT_INPUTS) {
    uuidCounter = 0;
    let out = null;
    let error = null;
    try {
      out = await parseImport(content, passphrase);
    } catch (e) {
      error = e.message;
    }
    importDispatch.push({ name, content, passphrase, encrypted: readEncrypted(content), kind: out?.kind ?? null, bundle: out?.bundle ?? null, error, errorMessage: error === "wrong_passphrase" ? en.configExport.wrongPassphrase : null });
  }

  // ------------------------------------------------------------ Copy Connection Info
  const FORMATS = ["url", "urlWithPassword", "jdbcUrl", "jdbcUrlWithCredentials", "hostPort", "dsn", "dsnWithPassword", "psqlCommand"];
  const copyInfo = [];
  const copyConfigs = [...CONNECTIONS, ...DATABASE_TYPES.filter((db) => !CONNECTIONS.some((c) => c.db_type === db)).map((db, i) => ({ id: `c-${db}`, name: db, db_type: db, host: `${db}.example.test`, port: 1000 + i, username: "user", password: `test-pass-${100 + i}`, database: i % 3 === 0 ? "" : "db1" }))];
  for (const config of copyConfigs) {
    const formats = urlBuilder.connectionUrlCopyFormats(config);
    const texts = {};
    for (const format of FORMATS) {
      try {
        texts[format] = urlBuilder.buildConnectionUrlCopy(config, format);
      } catch (e) {
        texts[format] = { error: e.message };
      }
    }
    let withDatabase = null;
    try {
      withDatabase = formats[0] ? urlBuilder.buildConnectionUrlCopy(config, formats[0], { database: "other_db" }) : null;
    } catch (e) {
      withDatabase = { error: e.message };
    }
    copyInfo.push({ config, supported: urlBuilder.connectionSupportsUrlCopy(config), formats, texts, withDatabase: { format: formats[0] ?? null, database: "other_db", text: withDatabase } });
  }
  const withPasswordFormats = [...urlBuilder.CONNECTION_URL_COPY_WITH_PASSWORD_FORMATS];

  // ------------------------------------------------------------ visible databases / schemas
  const DB_NAMES = ["appdb", "app_archive", "information_schema", "mysql", "performance_schema", "sys", "postgres", "template0", "template1", "shop", "Shop_EU", "tmp_1", "master", "model", "msdb", "tempdb"];
  const PATTERN_SETS = [undefined, [], ["app*"], ["*_eu"], ["shop", "tmp_?"], ["/^app/"], ["[a-z]*"], ["APP*"], ["  ", "app*"], ["*"]];
  const visibleDatabaseCases = { patternRegExp: [], parsePatterns: [], matches: [], filter: [], normalize: [], system: [], forConnection: [], schemas: [], enabled: [], canSave: [], draftId: [] };
  for (const pattern of ["app*", "*_eu", "tmp_?", "shop", "a.b", "[x]", "/^app/", "", "*", "a+b"]) visibleDatabaseCases.patternRegExp.push({ pattern, regexp: (({ source, flags }) => ({ source, flags }))(visible.visibleDatabasePatternRegExp(pattern)) });
  for (const value of ["", "app*", "app*, shop", "app*\nshop\n\n tmp_? ", " , ,", "a,b\r\nc"]) visibleDatabaseCases.parsePatterns.push({ value, patterns: visible.parseVisibleDatabasePatternsInput(value) });
  for (const patterns of PATTERN_SETS) {
    visibleDatabaseCases.enabled.push({ patterns: patterns ?? null, enabled: visible.visibleDatabasePatternsAreEnabled(patterns) });
    for (const name of DB_NAMES) visibleDatabaseCases.matches.push({ name, patterns: patterns ?? null, matches: visible.databaseNameMatchesVisiblePatterns(name, patterns) });
    for (const selected of [undefined, [], ["appdb", "shop"], ["missing"]]) visibleDatabaseCases.filter.push({ names: DB_NAMES, visibleDatabases: selected ?? null, patterns: patterns ?? null, result: visible.filterVisibleDatabaseNames(DB_NAMES, selected, patterns) });
  }
  for (const v of [undefined, [], ["a"]]) visibleDatabaseCases.enabled.push({ visibleDatabases: v ?? null, enabled: visible.visibleDatabaseFilterIsEnabled(v) });
  for (const selected of [[], ["appdb"], ["shop", "appdb", "missing", "shop"]]) visibleDatabaseCases.normalize.push({ selected, names: DB_NAMES, result: visible.normalizeVisibleDatabaseSelection(selected, DB_NAMES) });
  for (const selected of [[], ["a"]]) visibleDatabaseCases.canSave.push({ selected, canSave: visible.canSaveVisibleDatabaseSelection(selected) });
  for (const db of ["mysql", "postgres", "sqlserver", "oracle", "clickhouse", "mongodb", "sqlite", undefined]) for (const name of [...DB_NAMES, "pg_catalog", "pg_toast", "SYS", "SYSTEM", "system", "admin", "local", "config", "INFORMATION_SCHEMA"]) visibleDatabaseCases.system.push({ dbType: db ?? null, name, systemDatabase: visible.isSystemDatabaseName(db, name), systemSchema: visible.isSystemSchemaName(db, name) });
  const VISIBLE_CONNECTIONS = [undefined, { db_type: "mysql" }, { db_type: "mysql", visible_databases: ["appdb", "shop"] }, { db_type: "mysql", visible_database_patterns: ["app*"] }, { db_type: "postgres", visible_databases: ["appdb"], visible_database_patterns: ["tmp_?"] }, { db_type: "postgres", show_system_schemas: true }, { db_type: "postgres", visible_schemas: { appdb: ["public", "sales"] } }, { db_type: "oracle", visible_schemas: { ORCL: [] } }, { db_type: "sqlserver", visible_databases: [] }];
  const SCHEMA_NAMES = ["public", "sales", "reporting", "information_schema", "pg_catalog", "pg_toast", "dbo", "sys", "SYS", "SYSTEM", "APP"];
  for (const connection of VISIBLE_CONNECTIONS) {
    visibleDatabaseCases.forConnection.push({ connection: connection ?? null, names: DB_NAMES, result: visible.filterDatabaseNamesForConnection(DB_NAMES, connection), picker: visible.filterDatabaseNamesForVisiblePicker(DB_NAMES, connection), usesSchemaFilter: visible.connectionUsesVisibleSchemaFilter(connection) });
    for (const database of ["appdb", "ORCL", "other"]) for (const options of [undefined, { includeSystemSchemas: true }]) {
      visibleDatabaseCases.schemas.push({ connection: connection ?? null, database, options: options ?? null, names: SCHEMA_NAMES, result: visible.filterSchemaNamesForConnection(SCHEMA_NAMES, connection, database, options), picker: visible.filterSchemaNamesForVisiblePicker(SCHEMA_NAMES, connection, options), enabled: visible.visibleSchemaFilterIsEnabled(connection?.visible_schemas, database) });
    }
  }
  for (const seed of ["", "abc", "c-pg"]) visibleDatabaseCases.draftId.push({ seed, id: visible.buildDraftVisibleSchemasConnectionId(seed) });
  const normalizeSchemas = [[[], SCHEMA_NAMES], [["sales", "public", "missing", "sales"], SCHEMA_NAMES]].map(([selected, names]) => ({ selected, names, result: visible.normalizeVisibleSchemaSelection(selected, names) }));
  const visibleSchemasDialog = [];
  for (const configured of [undefined, [], ["public"], ["public", "missing"]]) for (const emptyMeansAll of [false, true]) {
    const initial = schemasDialog.initialVisibleSchemaSelection(SCHEMA_NAMES, configured, emptyMeansAll);
    const actions = [initial, new Set(), new Set(SCHEMA_NAMES), new Set(["sales"])].map((selection) => ({ selection: [...selection], action: schemasDialog.resolveVisibleSchemaSaveAction(selection, SCHEMA_NAMES, configured) }));
    visibleSchemasDialog.push({ names: SCHEMA_NAMES, configured: configured ?? null, emptySelectionMeansAll: emptyMeansAll, initial: [...initial], selectAll: [...schemasDialog.selectVisibleSchemas(SCHEMA_NAMES)], add: [...schemasDialog.addVisibleSchemas(new Set(["public"]), ["sales", "public"])], saveActions: actions });
  }

  // ------------------------------------------------------------ table-name filter (CS:221-231, CT:2125-2160, CS:1853, CS:1919)
  // The include/exclude matching itself runs in dbx-core (the `table_name_filter` list option).
  const ct = sfcScript("components/sidebar/ConnectionTree.vue");
  const tableFilterSources = { patternsFromDraft: sfcDeclaration(ct, "patternsFromDraft", "ConnectionTree.vue"), normalizeTableNameFilter: sfcDeclaration(cs, "normalizeTableNameFilter", "connectionStore.ts"), tableNameFilterIsEmpty: sfcDeclaration(cs, "tableNameFilterIsEmpty", "connectionStore.ts") };
  const patternsFromDraft = evalSfcDeclaration(tableFilterSources.patternsFromDraft, "patternsFromDraft", {}, "ConnectionTree.vue");
  const normalizeTableNameFilter = evalSfcDeclaration(tableFilterSources.normalizeTableNameFilter, "normalizeTableNameFilter", {}, "connectionStore.ts");
  const tableNameFilterIsEmpty = evalSfcDeclaration(tableFilterSources.tableNameFilterIsEmpty, "tableNameFilterIsEmpty", {}, "connectionStore.ts");
  const schemaCacheKey = evalSfcDeclaration(dispatchSources.find(([n]) => n === "schemaCacheKey")[1], "schemaCacheKey", {}, "connectionStore.ts");
  const scopeKeyFn = evalSfcDeclaration(dispatchSources.find(([n]) => n === "tableNameFilterScopeKey")[1], "tableNameFilterScopeKey", { schemaCacheKey }, "connectionStore.ts");
  const tableNameFilter = {
    patternsFromDraft: ["", "orders", "orders\nusers", " a* \r\n\r\n b? ", "x\n\n\ny"].map((value) => ({ value, patterns: patternsFromDraft(value) })),
    normalize: [undefined, null, {}, { includePatterns: [" a ", "", 3, "b"] }, { includePatterns: "x", excludePatterns: ["tmp_*"] }].map((filter) => ({ filter: filter ?? null, normalized: normalizeTableNameFilter(filter) })),
    isEmpty: [undefined, null, { includePatterns: [], excludePatterns: [] }, { includePatterns: ["a"], excludePatterns: [] }, { includePatterns: [], excludePatterns: ["b"] }].map((filter) => ({ filter: filter ?? null, empty: tableNameFilterIsEmpty(filter) })),
    scopeKey: [{ connectionId: "c-pg", database: "appdb", schema: "public", nodeKind: "group-tables" }, { connectionId: "c-pg", database: "appdb", schema: "public", nodeKind: "group-views" }, { connectionId: "c-my", database: "shop" }, { connectionId: "c:x", database: "a/b", schema: "s s", catalog: "cat" }, {}].map((parts) => ({ parts, key: scopeKeyFn(parts) })),
  };

  // ------------------------------------------------------------ table-reference drop text
  const tableDropCases = [];
  const SEPARATORS = [undefined, "tab", "comma", "newline", "comma-newline"];
  const payloads = [
    tableDrop.createTableReferencePayload({ connectionId: "c-pg", database: "appdb", schema: "public", tableName: "orders", databaseType: "postgres" }),
    tableDrop.createTableReferencePayload({ connectionId: "c-pg", database: "appdb", schema: "public", tableName: "Order Details", databaseType: "postgres" }),
    tableDrop.createTableReferencePayload({ connectionId: "c-my", database: "shop", tableName: "orders", databaseType: "mysql" }),
    tableDrop.createTableReferencePayload({ connectionId: "c-my", database: "shop", tableName: "select", databaseType: "mysql" }),
    tableDrop.createTableReferencePayload({ connectionId: "c-ms", database: "master", schema: "dbo", tableName: "Users", databaseType: "sqlserver" }),
    tableDrop.createTableReferencePayload({ connectionId: "c-ora", database: "ORCL", schema: "APP", tableName: "ORDERS", databaseType: "oracle" }),
    tableDrop.createTableReferencePayload({ connectionId: "c-ora", database: "ORCL", schema: "APP", tableName: "MixedCase", databaseType: "oracle" }),
    tableDrop.createTableReferencePayload({ connectionId: "c-pg", database: "appdb", referenceType: "database", databaseType: "postgres" }),
    tableDrop.createTableReferencePayload({ connectionId: "c-pg", database: "appdb", schema: "public", tableName: "orders", columnName: "customer_id", referenceType: "column", databaseType: "postgres" }),
    tableDrop.createMultiTableReferencePayload({ connectionId: "c-pg", database: "appdb", tableReferences: [{ schema: "public", tableName: "orders" }, { schema: "sales", tableName: "invoices" }], databaseType: "postgres" }),
    tableDrop.createMultiTableReferencePayload({ connectionId: "c-my", database: "shop", tableReferences: [{ tableName: "a" }, { tableName: "b c" }], databaseType: "mysql", tableNameSeparator: "newline", includeTableSchema: false }),
    tableDrop.createColumnReferencePayload({ connectionId: "c-pg", database: "appdb", schema: "public", columnNames: ["id", "Order Total", " ", null, "status"], databaseType: "postgres", columnNameSeparator: "comma" }),
    tableDrop.createColumnReferencePayload({ connectionId: "c-my", database: "shop", columnNames: ["id"], databaseType: "mysql" }),
    tableDrop.createTableReferencePayload({ connectionId: "c-ch", database: "default", tableName: "events", databaseType: "clickhouse" }),
    tableDrop.createTableReferencePayload({ connectionId: "c-lite", database: "main", tableName: "t", databaseType: "sqlite" }),
  ];
  for (const payload of payloads) {
    if (!payload) continue;
    for (const fallback of [undefined, "postgres"]) for (const sep of SEPARATORS) for (const includeTableSchema of [undefined, false]) {
      const options = { ...(sep ? { columnNameSeparator: sep, tableNameSeparator: sep } : {}), ...(includeTableSchema === false ? { includeTableSchema } : {}) };
      tableDropCases.push({ payload, fallbackDatabaseType: fallback ?? null, options, text: tableDrop.tableReferenceInsertText(payload, fallback, options) });
    }
  }
  const tablePayloadParse = [JSON.stringify(payloads[0]), JSON.stringify({ kind: "other" }), "not json", "", null, JSON.stringify({ ...payloads[0], tableReferences: [{ tableName: " " }, { tableName: "x", schema: 1 }] })].map((value) => ({ value, payload: tableDrop.parseTableReferencePayload(value) }));
  const payloadTypes = [["text/plain"], [tableDrop.DBX_TABLE_REFERENCE_MIME], ["Files", tableDrop.DBX_TABLE_REFERENCE_MIME.toUpperCase()], [], null].map((types) => ({ types, has: tableDrop.hasTableReferencePayloadType(types) }));

  // ------------------------------------------------------------ Vue spec calls
  uuidCounter = 0;
  const { calls, summary } = await runSpecs(SPECS);
  const { specCalls, skippedLarge, maxCallBytes } = groupSpecCalls(calls);

  const hashed = Object.fromEntries([...dispatchSources.map(([n, s]) => [`stores/connectionStore.ts#${n}`, s]), ...Object.entries(tableFilterSources).map(([n, s]) => [n === "patternsFromDraft" ? `components/sidebar/ConnectionTree.vue#${n}` : `stores/connectionStore.ts#${n}`, s])]);

  return {
    generatedBy: SCRIPT,
    sourceHashes: Object.fromEntries(Object.entries(hashed).map(([k, v]) => [k, sha256(v)])),
    inputs: { connections: CONNECTIONS, tunnelProfiles: TUNNEL_PROFILES, layout: LAYOUT },
    crypto: { iterations: 100000, saltBytes: 16, ivBytes: 12, encrypt, randomSample, wrongPassphrase: wrong, isEncrypted },
    bundle,
    exportDefaults: { defaultFileName: "dbx-connections.json", filters: [{ name: "JSON", extensions: ["json"] }], plaintextIndent: 2, encryptedFileIndent: 2 },
    snapshot,
    parseConfigObject: parseObject,
    selectBundle,
    navicat: navicatCases,
    dbeaver: dbeaverCases,
    importDetect: dbeaverDetect,
    datagrip: datagripCases,
    datagripFiles,
    datagripKeychainService: keychainService,
    importDispatch,
    importFileFilters: { dbx: [{ name: "DBX JSON", extensions: ["json"] }], navicat: [{ name: "Navicat Connection Export", extensions: ["ncx", "xml"] }], dbeaver: [{ name: "DBeaver Data Sources", extensions: ["json"] }], datagrip: [{ name: "DataGrip configuration files", extensions: ["xml"] }] },
    copyConnectionInfo: { formats: FORMATS, withPasswordFormats, cases: copyInfo },
    visibleDatabases: visibleDatabaseCases,
    visibleSchemaSelection: normalizeSchemas,
    visibleSchemasDialog,
    tableNameFilter,
    tableReferenceDrop: { mime: tableDrop.DBX_TABLE_REFERENCE_MIME, cases: tableDropCases, parse: tablePayloadParse, types: payloadTypes },
    specSummary: { specs: summary, maxCallBytes, skippedLarge },
    specCalls,
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("connection-transfer-parity.mjs");
if (isMain) {
  const fixture = await buildFixture();
  writeOrCheckCompact(OUTPUT, toFixtureValue(fixture), SCRIPT);
}
