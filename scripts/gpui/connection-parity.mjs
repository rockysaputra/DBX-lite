#!/usr/bin/env node
// Records how the Vue connection helpers behave, as replayable cases for the GPUI port
// (crates/dbx-gpui/tests/connection_parity.rs). Every output comes from the real modules:
//
// - lib/connection/connectionUrl.ts: parseConnectionUrl, and applyParsedConnectionUrl on the
//   dialog's default form (ConnectionDialog.vue `defaultForm`, evaluated from its source).
// - lib/connection/connectionPresentation.ts: connectionUrlPlaceholder for every Lite profile.
// - timeoutLimits.ts, connectionSubmitNormalization.ts, connectionPassword.ts,
//   connectionErrorHints.ts, connectionDatabaseInfo.ts and the per-type helpers
//   (postgresTlsMode, cassandraTlsOptions, elasticsearchKibanaProxy, spannerResourcePath,
//   oracleTnsConnection, sqlServerLegacyCompatibility, sshAuthMethod, tunnelProfiles).
//   The inputs mirror their *.spec.ts cases plus a few edge cases.
// - i18n/backend-errors.ts: translateBackendError with `t` from vue-i18n and the English locale.
// - `sfcSources`: the verbatim text of ConnectionDialog.vue's SFC-local rules (they cannot be
//   imported). `--check` then fails when Vue edits one, which is the signal to revisit
//   crates/dbx-gpui/src/connections/rules.rs, form.rs or submit.rs. `sfcSourceHashes` pins the
//   unnamed watchers ported there by a SHA-256 of their text.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/connection-parity.mjs [--check] [--out <file>]
import { createHash } from "node:crypto";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parse } from "vue/compiler-sfc";
import { createI18n } from "vue-i18n";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const src = join(root, "apps/desktop/src");
export const OUTPUT = join(root, "crates/dbx-gpui/tests/fixtures/connection-parity.json");
const DIALOG = join(src, "components/connection/ConnectionDialog.vue");

const load = (path) => import(pathToFileURL(join(src, path)).href);

/** `[input, preferredProfile?]`. Lite schemes, JDBC forms and the edge cases the port must match. */
const LITE_SCHEMES = ["mysql", "mariadb", "postgres", "postgresql", "redis", "rediss", "mongodb", "mongodb+srv", "dynamodb", "clickhouse", "sqlserver", "mssql", "oracle", "elasticsearch", "informix-sqli", "iris", "victoriametrics"];
const HTTP_LITE_PROFILES = ["clickhouse", "dynamodb", "elasticsearch", "victoriametrics"];
const URL_CASES = [
  ...LITE_SCHEMES.flatMap((s) => [[`${s}://db.example.com`], [`${s}://alice:pw@db.example.com:1234/app`], [`${s}://alice@db.example.com/app`], [`${s}://db.example.com:1234`]]),
  // %-encoding, IPv6, query params
  ["mysql://user:p%40ss%3Aw0rd@db.example.com:3307/app?charset=utf8mb4&ssl-mode=REQUIRED"],
  ["mysql://u:%E4%BD%A0%E5%A5%BD@h/d%20b"],
  ["mysql://u:%ZZbad@h/d"],
  ["mysql://u:%C3@h/d"],
  ["mysql://u:a%2Fb@h/d%2Fe/f"],
  ["postgres://u:p@[::1]:5433/app?sslmode=verify-full&application_name=dbx"],
  ["postgresql://u@[2001:DB8::1]/app"],
  ["mysql://h/db?name=My%20Conn&charset=utf8"],
  ["mysql://h/db?charset=utf8&NAME=+Spaced+"],
  ["postgres://u:p@h/db?name="],
  ["mysql://h.tidbcloud.com:4000/test"],
  ["mysql://h/db?require_ssl=true"],
  ["mysql://h/db?sslMode=verify-identity"],
  ["mysql://h/db?ssl-mode=disabled&useSSL=true&requireSSL=true"],
  ["mysql://h/db?useSSL=false&requireSSL=true"],
  ["mysql://h/db?verifyServerCertificate=yes"],
  ["postgres://h/db?sslmode=require"],
  ["postgres://h/db?sslmode=prefer"],
  ["MySQL://Alice:PW@DB.Example.com/App"],
  ["mysql://h:99999/db"],
  ["mysql://ho st/db"],
  ["mysql:db"],
  ["mysql:///db"],
  ["redis://:secret@cache:6380/2"],
  ["rediss://default:pw@cache/0#insecure"],
  ["redis://h/0?x=1#INSECURE"],
  ["redis://h/0#other"],
  // MongoDB
  ["mongodb://u:p%40ss@h1:27018,h2:27019/admin?replicaSet=rs0&authSource=admin"],
  ["mongodb+srv://u:p@cluster0.example.net/app?retryWrites=true"],
  ["mongodb://[::1]:27017/db"],
  ["mongodb://[::1/db"],
  ["mongodb://h:abc/db"],
  ["mongodb://h"],
  ["MONGODB://u:p@h:1/db"],
  ["mongodb:///db"],
  ["mongodb://us%C3%A9r:p%C3%A9:x@h/db"],
  ["mongodb://a@b@h/db?w=majority"],
  // http(s) with each Lite HTTP profile
  ...HTTP_LITE_PROFILES.flatMap((p) => [[`http://u:p@h:8123/db`, p], [`https://h/path/`, p], [`http://h:80/x`, p], [`https://h:443`, p]]),
  ["http://h:8123/db"],
  ["http://h:8123/db", "mysql"],
  ["https://dynamodb.eu-west-1.amazonaws.com", "dynamodb"],
  ["http://127.0.0.1:8000", "dynamodb"],
  ["https://dynamodb-fips.us-gov-west-1.amazonaws.com", "dynamodb"],
  ["https://dynamodb.cn-north-1.amazonaws.com.cn", "dynamodb"],
  // JDBC forms
  ["jdbc:sqlserver://h:1433;databaseName=d;user=u;password=p%40ss"],
  ["jdbc:sqlserver://h;database=d;encrypt=false;trustServerCertificate=true"],
  ["jdbc:sqlserver://h\\INST;user=sa;Password=x=y"],
  ["jdbc:oracle:thin:@//h:1521/svc"],
  ["jdbc:oracle:thin:@//h/svc?oracle.net.ssl=true"],
  ["jdbc:oracle:thin:@h:1521:SID"],
  ["jdbc:oracle:thin:@h:ORCL"],
  ["jdbc:oracle:thin:@(DESCRIPTION=(ADDRESS=(PROTOCOL=TCP)(HOST=db.example.com)(PORT=1522))(CONNECT_DATA=(SERVICE_NAME=orclpdb)))"],
  ["jdbc:oracle:thin:@ (DESCRIPTION=(ADDRESS=(HOST = db2.example.com))(CONNECT_DATA=(SID=XE))) "],
  ["jdbc:informix-sqli://h:9088/db:INFORMIXSERVER=x"],
  ["jdbc:informix-sqli://u:p%21@[::1]/db"],
  ["jdbc:informix-sqli://h/"],
  ["jdbc:mysql://h:3306/db?user=root&password=pw&useSSL=true&requireSSL=true"],
  ["jdbc:mysql://h/db;user=a;password=b"],
  ["jdbc:mariadb://h/db?characterEncoding=utf8"],
  ["jdbc:postgresql://h/db?sslmode=require&user=x"],
  ["jdbc:clickhouse://h:8123/db"],
  ["JDBC:MySQL://h/db"],
  // Not parseable in Lite (or at all)
  ["snowflake://x"],
  ["sqlite:///tmp/a.db"],
  ["cassandra://h:9042"],
  ["jdbc:snowflake://acct.snowflakecomputing.com"],
  [""],
  ["   "],
  ["::"],
  ["not a url"],
];

/** applyParsedConnectionUrl cases on a non-default form: `[name, baseOverrides, input, preferredProfile?]`. */
const APPLY_CASES = [
  // connectionUrl.victoriametrics.spec.ts
  ["victoriametrics tenant path keeps external config", { db_type: "victoriametrics", name: "VictoriaMetrics", host: "", port: 8428, username: "", password: "", ssl: false, external_config: { lookback: "7d" } }, "https://vm.example.com/select/42/prometheus", "victoriametrics"],
  // dynamodbConnectionPresentation.spec.ts
  ["dynamodb custom endpoint keeps region and credentials", { db_type: "dynamodb", driver_profile: "dynamodb", name: "DynamoDB Local", host: "127.0.0.1", port: 8000, username: "local", password: "local", database: "ap-southeast-1" }, "http://127.0.0.1:8000", "dynamodb"],
  ["dynamodb without region falls back", { db_type: "dynamodb", driver_profile: "dynamodb", name: "D", host: "h", port: 1, username: "", password: "", database: "" }, "http://127.0.0.1:8000", "dynamodb"],
  ["sqlserver drops legacy port_explicit", { db_type: "sqlserver", driver_profile: "sqlserver", name: "S", host: "h", port: 1433, username: "sa", password: "x", external_config: { port_explicit: true, other: 1 } }, "sqlserver://h/master"],
  ["sqlserver explicit port", { db_type: "sqlserver", driver_profile: "sqlserver", name: "S", host: "h", port: 1433, username: "sa", password: "x", external_config: { port_explicit: true } }, "mssql://h:1444/master"],
  ["credential-free url keeps typed credentials", { db_type: "postgres", driver_profile: "postgres", name: "P", host: "h", port: 5432, username: "me", password: "pw" }, "postgresql://other/db"],
  ["credential-free url with another profile drops credentials", { db_type: "postgres", driver_profile: "cockroachdb", name: "C", host: "h", port: 26257, username: "me", password: "pw" }, "postgresql://other/db"],
  ["url name overrides the form name", { name: "Mine" }, "mysql://h/db?name=%20From%20URL%20"],
  ["oracle jdbc sets connection type", { db_type: "oracle", driver_profile: "oracle", name: "O", host: "h", port: 1521, username: "system", password: "", oracle_connection_type: "tns" }, "jdbc:oracle:thin:@h:1521:SID"],
  ["victoriametrics root path defaults api path", { db_type: "victoriametrics", name: "V", host: "", port: 8428, username: "", password: "" }, "http://h:8428", "victoriametrics"],
];

const APPLY_FIELDS = ["db_type", "driver_profile", "driver_label", "host", "port", "name", "username", "password", "database", "url_params", "ssl", "connection_string", "oracle_connection_type", "external_config"];

const pick = (object, keys) => JSON.parse(JSON.stringify(Object.fromEntries(keys.map((k) => [k, object[k]]))));
/** JSON stand-ins for values JSON cannot hold. */
const encode = (v) => (v === undefined ? null : typeof v === "number" && !Number.isFinite(v) ? String(v) : v);

function scriptOf(file) {
  const { descriptor, errors } = parse(readFileSync(file, "utf8"), { filename: file });
  if (errors.length) throw new Error(`${file}: ${errors[0]}`);
  const script = descriptor.scriptSetup?.content ?? descriptor.script?.content;
  if (!script) throw new Error(`${file}: no script block`);
  return script;
}

/**
 * Verbatim text of `function <name>(…) {…}` or `const <name> … ;` in the SFC script, found by a
 * bracket scan that skips strings, template literals and comments.
 */
export function extractDeclaration(script, name) {
  const re = new RegExp(`(?:^|\\n)[ \\t]*((?:async\\s+)?function\\s+${name}\\s*\\(|const\\s+${name}\\b\\s*[:=])`, "g");
  const hits = [...script.matchAll(re)];
  if (hits.length !== 1) throw new Error(`ConnectionDialog.vue: expected one declaration of ${name}, found ${hits.length}`);
  const start = hits[0].index + hits[0][0].indexOf(hits[0][1]);
  const isFunction = /function/.test(hits[0][1]);
  let depth = 0;
  for (let i = start; i < script.length; i++) {
    const c = script[i];
    if (c === "/" && script[i + 1] === "/") {
      i = script.indexOf("\n", i);
      continue;
    }
    if (c === "/" && script[i + 1] === "*") {
      i = script.indexOf("*/", i) + 1;
      continue;
    }
    if (c === '"' || c === "'" || c === "`") {
      for (i++; i < script.length && script[i] !== c; i++) if (script[i] === "\\") i++;
      continue;
    }
    if (c === "(" || c === "[" || c === "{") depth++;
    if (c === ")" || c === "]" || c === "}") {
      depth--;
      if (isFunction && depth === 0 && c === "}") return script.slice(start, i + 1);
    }
    if (!isFunction && depth === 0 && c === ";") return script.slice(start, i + 1);
  }
  throw new Error(`ConnectionDialog.vue: unterminated declaration ${name}`);
}

/** The SFC-local rules ported by hand in rules.rs (CD line numbers as of this plan). */
const SFC_RULES = [
  "defaultForm", // CD:347-399
  "buildVictoriaMetricsExternalConfig", // CD:1492-1499
  "databaseLabel", // CD:2690-2695
  "databasePlaceholder", // CD:2697-2703
  "transportLayerDefaultName", // CD:2741-2745
  "defaultDatabaseForProfile", // CD:2766-2780
  "tlsCapableDatabaseTypes", // CD:3006-3031
  "supportsTlsToggle", // CD:3032
  "bareMysqlProfiles", // CD:3037
  "supportsMysqlTlsOptions", // CD:3038
  "nativePostgresTlsDatabaseTypes", // CD:3103
  "canUseTransportLayers", // CD:3173-3181
  "hasRequiredConnectionTarget", // CD:3455-3473
  "generateConnectionName", // CD:3793-3797
  "DEFAULT_SSH_USER", // CD:193
  "validateTransportLayers", // CD:5327-5365
  // Ported by hand in form.rs / submit.rs (Task 3).
  "applyProfile", // CD:2328-2480
  "onDbTypeChange", // CD:2782-2793
  "resetForm", // CD:4998-5033
  "connectionConfigForSubmit", // CD:3817-4256
  "formValueForSubmit", // CD:3698-3714
  "switchElasticsearchConnectionMode", // CD:429-435
  "resetElasticsearchProxyFields", // CD:416-427
  "applyConnectionUrlToForm", // CD:3620-3667
  "setSqlServerPortExplicit", // CD:704-714
  "setSqlServerDriverMode", // CD:1999-2021
  "resetTestState", // CD:4465-4476
];

/**
 * Text of the call expression that starts at `start` (e.g. `watch(`), through its closing `)` and
 * an optional `;`, with the same string- and comment-aware bracket scan as `extractDeclaration`.
 */
export function extractCallAt(script, start) {
  let depth = 0;
  for (let i = start; i < script.length; i++) {
    const c = script[i];
    if (c === "/" && script[i + 1] === "/") {
      i = script.indexOf("\n", i);
      continue;
    }
    if (c === "/" && script[i + 1] === "*") {
      i = script.indexOf("*/", i) + 1;
      continue;
    }
    if (c === '"' || c === "'" || c === "`") {
      for (i++; i < script.length && script[i] !== c; i++) if (script[i] === "\\") i++;
      continue;
    }
    if (c === "(" || c === "[" || c === "{") depth++;
    if (c === ")" || c === "]" || c === "}") {
      depth--;
      if (depth === 0 && c === ")") return script.slice(start, script[i + 1] === ";" ? i + 2 : i + 1);
    }
  }
  throw new Error("ConnectionDialog.vue: unterminated call");
}

/**
 * Unnamed watchers ported by hand, found by the source that opens them. Their text is long, so the
 * fixture pins a SHA-256 of it (`sfcSourceHashes`); a Vue edit still fails `--check`.
 */
const SFC_WATCHERS = {
  editConfigHydrationWatch: "watch(\n  [() => props.editConfig, open],", // CD:2499-2675 (form.rs from_config)
  visibleObjectFiltersWatch: "watch(\n  () => connectionConfigSnapshotForVisibleDatabases(),", // CD:5174-5183
};

function watcherHashes(script) {
  return Object.fromEntries(
    Object.entries(SFC_WATCHERS).map(([name, opening]) => {
      const start = script.indexOf(opening);
      if (start < 0 || script.indexOf(opening, start + 1) >= 0) throw new Error(`ConnectionDialog.vue: expected one ${name}`);
      return [name, createHash("sha256").update(extractCallAt(script, start)).digest("hex")];
    }),
  );
}

function englishT() {
  return load("i18n/locales/en.ts").then(({ default: en }) => {
    const i18n = createI18n({ legacy: false, locale: "en", fallbackLocale: "en", missingWarn: false, fallbackWarn: false, messages: { en } });
    return i18n.global.t;
  });
}

export async function buildFixture() {
  const script = scriptOf(DIALOG);
  const sfcSources = Object.fromEntries(SFC_RULES.map((name) => [name, extractDeclaration(script, name)]));
  const sfcSourceHashes = watcherHashes(script);

  const { parseConnectionUrl, applyParsedConnectionUrl } = await load("lib/connection/connectionUrl.ts");
  const { connectionUrlPlaceholder } = await load("lib/connection/connectionPresentation.ts");
  const timeouts = await load("lib/connection/timeoutLimits.ts");
  const submit = await load("lib/connection/connectionSubmitNormalization.ts");
  const password = await load("lib/connection/connectionPassword.ts");
  const hints = await load("lib/connection/connectionErrorHints.ts");
  const dbInfo = await load("lib/connection/connectionDatabaseInfo.ts");
  const pgTls = await load("lib/connection/postgresTlsMode.ts");
  const cassandra = await load("lib/connection/cassandraTlsOptions.ts");
  const es = await load("lib/connection/elasticsearchKibanaProxy.ts");
  const spanner = await load("lib/connection/spannerResourcePath.ts");
  const oracle = await load("lib/connection/oracleTnsConnection.ts");
  const mssql = await load("lib/connection/sqlServerLegacyCompatibility.ts");
  const ssh = await load("lib/connection/sshAuthMethod.ts");
  const tunnels = await load("lib/connection/tunnelProfiles.ts");
  const { translateBackendError } = await load("i18n/backend-errors.ts");
  const { DEFAULT_EDITOR_SETTINGS } = await load("stores/settingsStore.ts");
  const { REDIS_SCAN_PAGE_SIZE_DEFAULT } = await load("lib/redis/redisKeyPattern.ts");
  const { CONNECTION_PICKER_OPTIONS, CONNECTION_PROFILES } = await load("types/generated/connectionProfiles.ts");
  const { filterLiteConnectionOptions } = await load("lib/connection/liteConnectionOptions.ts");
  const t = await englishT();

  // defaultForm, evaluated from the SFC text with the store defaults it reads.
  const formBody = sfcSources.defaultForm.slice(sfcSources.defaultForm.indexOf("=>") + 2).replace(/;\s*$/, "");
  const defaultForm = () => new Function("settingsStore", "REDIS_SCAN_PAGE_SIZE_DEFAULT", `return ${formBody};`)({ editorSettings: DEFAULT_EDITOR_SETTINGS }, REDIS_SCAN_PAGE_SIZE_DEFAULT);

  const url = URL_CASES.map(([input, preferredProfile]) => {
    const entry = { input, ...(preferredProfile ? { preferredProfile } : {}) };
    try {
      const parsed = parseConnectionUrl(input, preferredProfile);
      return { ...entry, output: JSON.parse(JSON.stringify(parsed)), applied: pick(applyParsedConnectionUrl(defaultForm(), parsed), APPLY_FIELDS) };
    } catch (error) {
      return { ...entry, error: error.message };
    }
  });
  const urlApply = APPLY_CASES.map(([name, overrides, input, preferredProfile]) => {
    const base = { ...defaultForm(), ...overrides };
    const parsed = parseConnectionUrl(input, preferredProfile);
    return { name, base: JSON.parse(JSON.stringify(base)), input, ...(preferredProfile ? { preferredProfile } : {}), applied: pick(applyParsedConnectionUrl(base, parsed), APPLY_FIELDS) };
  });

  const liteProfiles = filterLiteConnectionOptions(CONNECTION_PICKER_OPTIONS).map((o) => o.value);
  const placeholders = liteProfiles.map((profile) => {
    const dbType = CONNECTION_PROFILES[profile].type;
    return { profile, dbType, output: connectionUrlPlaceholder(dbType, profile) };
  });

  const timeoutCases = [undefined, Number.NaN, -5, 0, 0.4, 0.5, 10, 299.6, 301, 4000, Number.POSITIVE_INFINITY].map((input) => ({
    input: encode(input),
    connect: timeouts.normalizeConnectTimeoutSecs(input),
    query: timeouts.normalizeQueryTimeoutSecs(input),
  }));

  // connectionSubmitNormalization.spec.ts plus representable variants.
  const pgConfig = (overrides = {}) => ({ id: "test", name: "Test", db_type: "postgres", host: "localhost", port: 5432, username: "user", password: "pw", ...overrides });
  const timeoutNormalization = [
    [pgConfig({ connect_timeout_inherit: true, query_timeout_inherit: true, idle_timeout_secs: -1, keepalive_interval_secs: Number.NaN }), 12, 34],
    [pgConfig({ query_timeout_secs: Number.NaN, idle_timeout_secs: -1, keepalive_interval_secs: -2 }), 12, 34],
    [pgConfig({ connect_timeout_secs: 900, query_timeout_secs: 9000, idle_timeout_secs: 5, keepalive_interval_secs: 0 }), 12, 34],
    [pgConfig({ connect_timeout_secs: 0, query_timeout_secs: 0, idle_timeout_secs: 600, keepalive_interval_secs: 3600 }), 400, 5000],
    [pgConfig({ connect_timeout_inherit: true, query_timeout_inherit: true, connect_timeout_secs: 50, query_timeout_secs: 50 }), 0, 4000],
  ].map(([config, connectSecs, querySecs]) => {
    const input = Object.fromEntries(Object.entries(config).map(([k, v]) => [k, encode(v)]));
    const out = structuredClone(config);
    submit.normalizeConnectionTimeouts(out, connectSecs, querySecs);
    return { fn: "normalizeConnectionTimeouts", config: input, connectSecs, querySecs, output: pick(out, ["connect_timeout_secs", "query_timeout_secs", "idle_timeout_secs", "keepalive_interval_secs"]) };
  });
  const scopeNormalization = [
    pgConfig({ one_time: false, read_only: false, save_password: undefined, production_databases: [" app ", "app", ""] }),
    pgConfig({ one_time: true, read_only: true, save_password: false, is_production: true, production_databases: [] }),
    pgConfig({ db_type: "sqlite", host: "/tmp/a.db", port: 0, production_databases: ["main"] }),
    pgConfig({ db_type: "redis", production_databases: ["0", "1", " 0"] }),
    pgConfig({ db_type: "mysql", is_production: false, production_databases: ["b", "a", "b"] }),
  ].map((config) => {
    const out = structuredClone(config);
    submit.normalizeConnectionScope(out);
    return { fn: "normalizeConnectionScope", config, output: pick(out, ["one_time", "read_only", "save_password", "is_production", "production_databases"]) };
  });

  // connectionPassword.spec.ts
  const promptConfig = (overrides = {}) => ({ id: "connection-1", name: "Connection", db_type: "impala", host: "127.0.0.1", port: 21050, username: "", password: "", save_password: false, ...overrides });
  const passwordPrompt = [
    promptConfig(),
    promptConfig({ url_params: "transportMode=binary;auth=noSasl" }),
    promptConfig({ url_params: "AUTH=NOSASL&fetchSize=1000" }),
    promptConfig({ url_params: "auth=LDAP" }),
    promptConfig({ url_params: "principal=impala/_HOST@EXAMPLE.COM" }),
    promptConfig({ url_params: "auth=noSasl;principal=impala/_HOST@EXAMPLE.COM" }),
    promptConfig({ url_params: "?;auth = nosasl ;&" }),
    promptConfig({ db_type: "kyuubi", port: 10009, url_params: "auth=NONE" }),
    promptConfig({ db_type: "kyuubi", port: 10009, url_params: "auth=NOSASL" }),
    promptConfig({ db_type: "kyuubi", port: 10009, url_params: "" }),
    promptConfig({ db_type: "kyuubi", port: 10009, url_params: "auth=LDAP" }),
    promptConfig({ db_type: "kyuubi", port: 10009, url_params: "principal=hive/_HOST@EXAMPLE.COM" }),
    promptConfig({ db_type: "hive", driver_profile: "kyuubi", port: 10009 }),
    promptConfig({ db_type: "mysql", port: 3306, url_params: "auth=noSasl" }),
    promptConfig({ db_type: "postgres", port: 5432, save_password: true }),
    promptConfig({ db_type: "postgres", port: 5432, password: "typed" }),
  ].map((config) => ({ config, needsPrompt: password.connectionNeedsPasswordPrompt(config), passwordless: password.connectionUsesPasswordlessAuthentication(config) }));

  // connectionErrorHints.spec.ts
  const mysqlConfig = (urlParams, overrides = {}) => ({ id: "mysql-test", name: "MySQL", db_type: "mysql", host: "127.0.0.1", port: 3306, username: "root", password: "", url_params: urlParams, ssl: false, ...overrides });
  const jdbcConfig = { id: "jdbc-test", name: "TDengine JDBC", db_type: "jdbc", host: "127.0.0.1", port: 6041, username: "root", password: "", database: "dbx_tdengine_demo", ssl: false };
  const TLS = "MySQL connection failed: TLS handshake failed";
  const MISSING_CLASS = "Missing Java class com.alibaba.fastjson.JSONException. Install the required runtime dependency.";
  const hintCases = [
    [mysqlConfig("ssl-mode=preferred"), TLS],
    [mysqlConfig("sslMode=REQUIRED"), "MySQL connection failed: Driver error: `Client asked for SSL but server does not have this capability'"],
    [mysqlConfig("useSSL=true&requireSSL=true&verifyServerCertificate=true"), TLS],
    [mysqlConfig("verifyServerCertificate=true"), TLS],
    [mysqlConfig("useSSL=false&requireSSL=true&verifyServerCertificate=true"), TLS],
    [mysqlConfig("useSSL=false&useSSL=true"), TLS],
    [mysqlConfig("useSSL=true&useSSL=false"), TLS],
    [mysqlConfig("require_ssl=false&verifyServerCertificate=true"), TLS],
    [mysqlConfig("require_ssl=true&useSSL=false"), TLS],
    [mysqlConfig("require_ssl=false&require_ssl=true"), TLS],
    [mysqlConfig("require_ssl=true&require_ssl=false"), TLS],
    [mysqlConfig("sslMode=VERIFY_CA"), "MySQL connection failed: invalid peer certificate: Other(OtherError(UnsupportedCertVersion))"],
    [mysqlConfig("ssl-mode=disabled"), TLS],
    [mysqlConfig("ssl_mode=prefer"), TLS],
    [mysqlConfig("ssl-mode=preferred"), "Access denied for user root"],
    [mysqlConfig(undefined), "MySQL connection failed: Server error: `ERROR 1045 (28000): Access denied for user 'root'@'192.168.100.133' (using password: NO)'"],
    [mysqlConfig(undefined, { password: "typed" }), "Access denied for user 'root'@'192.168.100.133' (using password: YES)"],
    [mysqlConfig(undefined), TLS],
    [mysqlConfig(undefined, { ssl: true }), TLS],
    [mysqlConfig("useSSL=maybe"), "tls certificate unknown ca"],
    [mysqlConfig("ssl-mode=required"), `${TLS}\n\n${t("connection.mysqlTlsConnectionFailureHint")}`],
    [jdbcConfig, MISSING_CLASS],
    [jdbcConfig, "java.lang.NoClassDefFoundError: x"],
    [mysqlConfig(undefined), MISSING_CLASS],
    [null, TLS],
  ];
  const sqliteConfig = { ...mysqlConfig(undefined), db_type: "sqlite", host: "/tmp/encrypted.db", port: 0 };
  const errorHints = [
    ...hintCases.map(([config, message]) => ({ fn: "appendConnectionErrorHints", config, message, output: hints.appendConnectionErrorHints(config ?? undefined, message, t) })),
    ...[
      [sqliteConfig, "Selected file is not a valid SQLite database file."],
      [{ ...sqliteConfig, password: "typed" }, "Selected file is not a valid SQLite database file."],
      [sqliteConfig, "SQLite connection failed: unable to open database file"],
    ].map(([config, message]) => ({ fn: "isSqliteMissingEncryptionPasswordFailure", config, message, output: hints.isSqliteMissingEncryptionPasswordFailure(config, message) })),
    ...[
      [mysqlConfig(undefined), "ACCESS DENIED FOR USER 'x'@'h'\n(using password:   no)"],
      [mysqlConfig(undefined, { password: "typed" }), "Access denied for user 'x' (using password: NO)"],
      [{ ...mysqlConfig(undefined), db_type: "postgres" }, "Access denied for user 'x' (using password: NO)"],
    ].map(([config, message]) => ({ fn: "isMysqlMissingPasswordFailure", config, message, output: hints.isMysqlMissingPasswordFailure(config, message) })),
  ];

  // Per-type helpers: `{fn, args, output}`; mutating helpers record the mutated object.
  const typeOptions = [];
  const record = (fn, args, output) => typeOptions.push({ fn, args: args.map(encode), output: output === undefined ? null : JSON.parse(JSON.stringify(output)) });
  for (const [value, ssl] of [[undefined, false], [undefined, true], ["disable", false], ["prefer", true], [" Require ", false], ["verify-ca", false], ["VERIFY-FULL", false], ["verify_identity", false], ["verify-identity", true], ["bogus", true]]) {
    record("postgresTlsModeForForm", [value, ssl], pgTls.postgresTlsModeForForm(value, ssl));
  }
  for (const params of ["sslmode=require&legacy_tls=true", "legacy_tls=1", "legacy_tls=false", "?legacy_tls=%20On%20", "legacy_tls=yes&legacy_tls=no", undefined, ""]) {
    record("postgresLegacyTlsEnabled", [params], pgTls.postgresLegacyTlsEnabled(params));
  }
  for (const [params, enabled] of [["sslmode=require&application_name=dbx", true], ["sslmode=require&application_name=dbx&legacy_tls=true", false], ["legacy_tls=0&a=b+c&legacy_tls=1", true], ["?x=%E4%BD%A0&y=a b", false], [undefined, true]]) {
    record("setPostgresLegacyTlsEnabled", [params, enabled], pgTls.setPostgresLegacyTlsEnabled(params, enabled));
  }
  for (const value of [
    { tls: { truststore_path: "/certs/client.truststore", truststore_password: "trust", keystore_path: "/certs/client.keystore", keystore_password: "key", ignored: true } },
    { tls: { truststore_path: 42 } },
    { tls: [] },
    null,
    "tls",
  ]) {
    record("cassandraTlsConfigFromExternalConfig", [value], cassandra.cassandraTlsConfigFromExternalConfig(value));
  }
  for (const tls of [
    { truststore_path: "  /certs/client.p12  ", truststore_password: " trust-secret ", keystore_path: "  /certs/client.jks  ", keystore_password: " key-secret " },
    { truststore_path: "", truststore_password: "", keystore_path: "", keystore_password: "" },
    { truststore_path: "   ", truststore_password: "", keystore_path: "", keystore_password: "" },
    { truststore_path: "", truststore_password: "x", keystore_path: "", keystore_password: "" },
  ]) {
    record("buildCassandraExternalConfig", [tls], cassandra.buildCassandraExternalConfig(tls));
  }
  for (const value of ["", "kibana", "/kibana/", " //a/b// "]) record("normalizeKibanaBasePath", [value], es.normalizeKibanaBasePath(value));
  for (const value of ["", "/", "GET /", "get   _cluster/health", "  /_cat/health\r\nsecond", "GET\t/_ping", "GETx", "health"]) {
    record("normalizeElasticsearchConnectivityCheckPath", [value], es.normalizeElasticsearchConnectivityCheckPath(value));
  }
  const esConfigs = [undefined, null, [], { mode: "kibana", kibanaBasePath: "kb/" }, { mode: "kibana", kibanaBasePath: 3 }, { mode: "direct", kibanaBasePath: "/kb", connectivityCheckPath: "GET _ping", indexGroupingPattern: "  -\\d+$ " }, { connectivityCheckPath: 5, indexGroupingPattern: 5 }];
  for (const value of esConfigs) {
    record("elasticsearchConnectionModeFromConfig", [value], es.elasticsearchConnectionModeFromConfig(value));
    record("elasticsearchKibanaBasePathFromConfig", [value], es.elasticsearchKibanaBasePathFromConfig(value));
    record("elasticsearchConnectivityCheckPathFromConfig", [value], es.elasticsearchConnectivityCheckPathFromConfig(value));
    record("elasticsearchIndexGroupingPatternFromConfig", [value], es.elasticsearchIndexGroupingPatternFromConfig(value));
  }
  for (const value of [true, "true", "TRUE", "1", "yes", "YES", "on", "ON", " yes ", false, "false", "0", "no", "off", "", 1, null]) {
    record("elasticsearchConnectivityCheckDisabledFromConfig", [{ connectivityCheckDisabled: value }], es.elasticsearchConnectivityCheckDisabledFromConfig({ connectivityCheckDisabled: value }));
  }
  for (const args of [
    ["direct", "", "", "", true],
    ["direct", "/kb", "", "", false],
    ["direct", "", "GET /_ping", " x ", false],
    ["kibana", "", "", "", false],
    ["kibana", "/kb/", "_health", "-\\d+", true],
  ]) {
    record("buildElasticsearchExternalConfig", args, es.buildElasticsearchExternalConfig(...args));
  }
  const RESOURCE_PATH = "projects/p1/instances/i1/databases/db1";
  for (const dbType of ["spanner", "bigquery"]) record("isSpannerConnection", [dbType], spanner.isSpannerConnection({ db_type: dbType }));
  for (const path of [RESOURCE_PATH, "  /projects/p1/instances/i1/databases/db1/  ", "Projects/p1/Instances/i1/Databases/db1", "projects/p1/databases/db1", "projects/p1/instances/i1/databases/db1/backups/b1", "projects/p1/instances//databases/db1", undefined, "", "projects/p1/instances//databases/", "projects/p1/instances/i1/databases", "jdbc:cloudspanner:/whatever"]) {
    record("parseSpannerResourcePath", [path], spanner.parseSpannerResourcePath(path));
    record("spannerResourceParts", [path], spanner.spannerResourceParts(path));
    record("hasSpannerResourcePath", [path], spanner.hasSpannerResourcePath({ database: path }));
    record("spannerDisplayDatabase", [path], spanner.spannerDisplayDatabase(path));
  }
  for (const parts of [{ project: "p1", instance: "i1", database: "db1" }, { project: "p1", instance: "", database: "db1" }, { project: "", instance: "", database: "" }, { project: "projects/p1", instance: " i1 ", database: "a/ /" }, { project: "//", instance: "x", database: "" }]) {
    record("formatSpannerResourcePath", [parts], spanner.formatSpannerResourcePath(parts));
  }
  for (const args of [[RESOURCE_PATH, "database", "db2"], [undefined, "project", "p1"], ["projects/px/instances/ix/databases/dx", "project", RESOURCE_PATH], ["garbage", "instance", "i9"]]) {
    record("withSpannerResourcePart", args, spanner.withSpannerResourcePart(...args));
  }
  for (const config of [
    { host: " ", port: 0, username: "root", password: "pw", database: ` /${RESOURCE_PATH}/ `, url_params: "credentials=/path/key.json" },
    { host: "localhost", port: 9010, username: "", password: "", database: RESOURCE_PATH },
    { host: "h", port: 443, username: "", password: "", database: " /projects/p/instances//databases/ " },
    { host: "h", port: 443, username: "", password: "", database: "  " },
  ]) {
    const out = structuredClone(config);
    spanner.normalizeSpannerConnection(out);
    record("normalizeSpannerConnection", [config], out);
  }
  for (const schema of ["", "public"]) record("spannerSchemaDisplayName", [schema], spanner.spannerSchemaDisplayName(schema));
  for (const path of [RESOURCE_PATH, "projects/p 1/instances/i/databases/d", "", "a/é~*'()!/%"]) record("encodeSpannerResourcePath", [path], spanner.encodeSpannerResourcePath(path));
  const tnsValue = oracle.buildOracleTnsConnectionString("DBX_FAILOVER", "C:\\oracle network\\admin");
  for (const value of [tnsValue, "jdbc:oracle:thin:@//db.example.com:1521/ORCLPDB1", "jdbc:oracle:thin:@db.example.com:1521:ORCL", "jdbc:oracle:thin:@(DESCRIPTION=(ADDRESS=(HOST=db.example.com)))", "jdbc:oracle:thin:@DBX%ZZ?TNS_ADMIN=%2Fopt%2Foracle", " JDBC:ORACLE:THIN:@alias?TNS_ADMIN=+x+&TNS_ADMIN=y?z ", "jdbc:oracle:thin:@", "jdbc:oracle:thin:@%20?x=1", undefined]) {
    record("parseOracleTnsConnectionString", [value], oracle.parseOracleTnsConnectionString(value));
  }
  for (const args of [["DBX_FAILOVER", "C:\\oracle network\\admin"], [" a b/c ", " /opt/oracle/tnsnames.ora "], ["x", ""]]) {
    record("buildOracleTnsConnectionString", args, oracle.buildOracleTnsConnectionString(...args));
  }
  for (const path of ["C:\\oracle\\network\\admin\\tnsnames.ora", "C:\\tnsnames.ora", "/opt/oracle/network/admin/tnsnames.ora", "/tnsnames.ora", "\\tnsnames.ora", "tnsnames.ora", "/opt/TNSNAMES.ORA", "/opt/mytnsnames.ora", "  ", "/opt/admin"]) {
    record("normalizeOracleTnsAdminPath", [path], oracle.normalizeOracleTnsAdminPath(path));
  }
  for (const params of ["sqlserverEncryption=disabled", "applicationName=dbx;encrypt=false", "?Encrypt=0&applicationName=dbx", "encrypt=true", "", undefined, "encrypt=%20OFF%20"]) {
    record("isSqlServerNativeEncryptionDisabled", [params], mssql.isSqlServerNativeEncryptionDisabled(params));
  }
  for (const [params, disabled] of [["applicationName=dbx;encrypt=true", true], ["applicationName=dbx;sqlserverEncryption=disabled", false], [undefined, false], ["a=b c;ENCRYPT=x", true]]) {
    record("setSqlServerNativeEncryptionDisabled", [params, disabled], mssql.setSqlServerNativeEncryptionDisabled(params, disabled));
  }
  const mssqlConfig = (urlParams, overrides = {}) => ({ id: "sqlserver", name: "SQL Server", db_type: "sqlserver", driver_profile: "sqlserver", driver_label: "SQL Server", host: "127.0.0.1", port: 1433, username: "sa", password: "", database: "master", url_params: urlParams, ...overrides });
  for (const config of [
    mssqlConfig("sqlserverEncryption=disabled"),
    mssqlConfig("applicationName=dbx;sqlserverEncryption=off;encrypt=false"),
    mssqlConfig("applicationName={DBX; Client};password={a;b}};c};sqlserverEncryption=disabled;encrypt=false"),
    mssqlConfig("applicationName={DBX}}; Client};sqlserverEncryption=disabled;encrypt=false"),
    mssqlConfig("applicationName=dbx;encrypt=false"),
    mssqlConfig("?;;sqlserverEncryption = NO&x=1;"),
    mssqlConfig("sqlserverEncryption=disabled", { db_type: "mysql" }),
  ]) {
    const out = structuredClone(config);
    mssql.migrateSqlServerLegacyCompatibilityConfig(out);
    record("migrateSqlServerLegacyCompatibilityConfig", [config], pick(out, ["db_type", "driver_profile", "driver_label", "url_params"]));
  }
  for (const enabled of [true, false]) {
    const out = mssqlConfig("applicationName=dbx&encrypt=false");
    mssql.setSqlServerLegacyCompatibilityConfig(out, enabled);
    record("setSqlServerLegacyCompatibilityConfig", [mssqlConfig("applicationName=dbx&encrypt=false"), enabled], pick(out, ["db_type", "driver_profile", "driver_label", "url_params"]));
  }
  for (const config of [mssqlConfig("", { driver_profile: "sqlserver-legacy" }), mssqlConfig("", { driver_profile: "sqlserver-legacy", db_type: "mysql" }), mssqlConfig("")]) {
    record("sqlServerUsesLegacyCompatibility", [config], mssql.sqlServerUsesLegacyCompatibility(config));
    record("requiresSqlServerLegacyCompatibilityComponent", [config], mssql.requiresSqlServerLegacyCompatibilityComponent(config));
  }
  const sshLayer = (overrides = {}) => ({ type: "ssh", id: "ssh-1", name: "", enabled: true, host: "jump.example.com", port: 22, user: "root", password: "password-secret", key_path: "~/.ssh/id_ed25519", key_passphrase: "key-secret", connect_timeout_secs: 5, expose_lan: false, use_ssh_agent: false, ssh_agent_sock_path: "/custom/agent.sock", auth_method: "password", ...overrides });
  for (const [overrides, method] of [[{}, "agent"], [{ auth_method: "agent", use_ssh_agent: true }, "password"], [{ auth_method: "agent", use_ssh_agent: true }, "key"], [{ auth_method: "agent", use_ssh_agent: true }, "key+password"], [{ auth_method: "agent", use_ssh_agent: true }, "none"], [{}, "bogus"]]) {
    const out = sshLayer(overrides);
    ssh.applySshAuthMethod(out, method);
    record("applySshAuthMethod", [sshLayer(overrides), method], out);
  }
  for (const overrides of [{}, { key_path: "  " }, { key_path: "", password: "" }, { key_path: "", password: "", use_ssh_agent: true }, { key_path: "", password: "", auth_method: "" }]) {
    record("inferSshAuthMethod", [sshLayer(overrides)], ssh.inferSshAuthMethod(sshLayer(overrides)));
  }
  const maskId = (layer) => ({ ...layer, id: "<uuid>" });
  for (const type of ["ssh", "proxy", "http_tunnel", "other"]) record("createTunnelProfile", [type], maskId(tunnels.createTunnelProfile(type)));
  const sshProfile = (overrides = {}) => ({ ...tunnels.createTunnelProfile("ssh"), id: "profile-1", name: "Bastion", host: "bastion.example.com", user: "deploy", password: "s3cret", ...overrides });
  const proxyProfile = { ...tunnels.createTunnelProfile("proxy"), id: "proxy-1", host: "127.0.0.1", port: 1080 };
  const httpProfile = { ...tunnels.createTunnelProfile("http_tunnel"), id: "http-1", url: "https://example.com/dbx_tunnel.php" };
  for (const profile of [sshProfile(), sshProfile({ user: "", port: 0 }), sshProfile({ host: "" }), proxyProfile, { ...proxyProfile, proxy_type: "http", port: 0 }, { ...proxyProfile, host: "" }, httpProfile, { ...httpProfile, url: "" }]) {
    record("tunnelProfileSummary", [profile], tunnels.tunnelProfileSummary(profile));
    record("layerReferencesProfile", [profile], tunnels.layerReferencesProfile(profile));
  }
  record("layerReferencesProfile", [{ ...proxyProfile, profile_id: "p" }], true);
  for (const [profile, previous] of [[sshProfile(), { id: "layer-1", enabled: false }], [sshProfile(), { id: "layer-1", enabled: true }], [sshProfile({ name: "" }), undefined], [proxyProfile, { id: "", enabled: true }], [httpProfile, { id: "l", enabled: true }]]) {
    const stub = tunnels.tunnelProfileReferenceLayer(profile, previous);
    record("tunnelProfileReferenceLayer", [profile, previous], previous?.id ? stub : maskId(stub));
  }
  const stub = tunnels.tunnelProfileReferenceLayer(sshProfile(), { id: "layer-1", enabled: true });
  for (const [layer, profile] of [[stub, sshProfile()], [stub, undefined], [{ ...stub, enabled: false }, proxyProfile]]) {
    record("detachTunnelProfileLayer", [layer, profile], tunnels.detachTunnelProfileLayer(layer, profile));
  }
  // connectionDatabaseInfo.spec.ts
  const h2Config = (overrides = {}) => ({ id: "connection-1", name: "Local H2", db_type: "h2", driver_label: "H2", host: "127.0.0.1", port: 9092, username: "sa", password: "pw", ...overrides });
  for (const [value, config] of [
    ["Connection successful", h2Config()],
    ["Connection successful", h2Config({ database: "app" })],
    ["Connection successful", h2Config({ driver_label: "  ", db_type: "mysql" })],
    [{ message: "Connection successful", databaseInfo: { productName: "  H2  ", productVersion: " 2.2.224 ", currentDatabase: " testdb ", serverCharset: " utf8mb4 ", driverName: " ", unquotedIdentifierCase: "UPPER", quotedIdentifierCase: "camel" } }, h2Config()],
    [{ message: "ok", databaseInfo: { productName: "H2", currentDatabase: "app", driverName: "H2 JDBC Driver", jdbcVersion: "4.2" } }, h2Config()],
    [{ message: "ok", databaseInfo: [] }, h2Config({ driver_label: "", database: " " })],
    [{ message: 5 }, h2Config()],
  ]) {
    let output;
    try {
      output = dbInfo.normalizeConnectionTestResult(value, config);
    } catch (error) {
      output = { error: error.message };
    }
    record("normalizeConnectionTestResult", [value, config], output);
  }
  const info = { productName: "H2", productVersion: "2.2", currentDatabase: "app", driverName: "H2 JDBC Driver", unquotedIdentifierCase: "upper", jdbcVersion: "4.2" };
  record("databaseInfoRows", [info], dbInfo.databaseInfoRows(info));
  record("databaseInfoSummary", [info], dbInfo.databaseInfoSummary(info));
  record("databaseInfoSummary", [{ productVersion: "1" }], dbInfo.databaseInfoSummary({ productVersion: "1" }));
  record("databaseInfoCopyText", [info], dbInfo.databaseInfoCopyText(info, (field) => `[${field}]`, (value) => value.toUpperCase()));
  const original = h2Config({ transport_layers: [{ id: "ssh", type: "ssh", host: "jump", port: 22, user: "root", password: "pw" }] });
  for (const [config, sourceName] of [
    [original, undefined],
    [Object.fromEntries(Object.entries(original).reverse()), undefined],
    [{ ...original, password: "other" }, undefined],
    [{ ...original, name: "Renamed" }, undefined],
    [original, ""],
    [{ ...original, database_info: { productName: "MySQL" }, note: "n", default_schema: "s" }, undefined],
    [{ ...original, name: "Ünïcode 🚀", url_params: "a=\u0001\n\"\\", ratio: 0.5, nested: { z: null, a: [true, 1e21] } }, "Ü"],
  ]) {
    record("connectionConfigFingerprint", [config, sourceName], dbInfo.connectionConfigFingerprint(config, sourceName));
  }

  // backendErrors.spec.ts (string inputs) plus the tagged AI CLI and agent-data paths.
  const backendErrorInputs = [
    "some driver specific failure",
    "Failed to list Nacos namespaces: NACOS_ERROR[v3ManagedNamespacesRequired]: access denied",
    "NACOS_ERROR[managedNamespacesRequired]: 403 Forbidden",
    'NACOS_ERROR[managedNamespaceAccessDenied]: One or more configured namespace IDs are not readable: namespace "team-a" naming: forbidden',
    "Apache Phoenix JDBC driver is not installed. Install it from the Driver Manager, then retry.",
    "DBX JDBC plugin is not installed. Install Apache Phoenix JDBC from the Driver Manager, then retry.",
    "SSH layer 1 failed: SSH keyboard-interactive authentication was cancelled",
    "SSH keyboard-interactive authentication was cancelled",
    "Streaming export is unsupported for this query. Simplify it or use a supported driver.",
    "Streaming export needs a result-set session, but this driver returned no session_id.",
    "The previous DuckDB query is still stopping. Please try again shortly.",
    ["Failed to remove the old JRE directory: C:\\dbx\\jre21", "Possible causes:", "  - a dbx Agent / java process still holds the directory", "  - antivirus software is scanning it", "Close any process that may hold the directory, or restart dbx and try again.", "(original error: Access is denied. (os error 5))"].join("\n"),
    "Failed to remove the old JRE directory: /home/u/.dbx/jre21 (original error: Permission denied (os error 13))",
    "JRE jre21 is in use by drivers: MySQL, PostgreSQL. Uninstall them first.",
    "agent-registry.json not found in the ZIP; not a valid offline driver package.",
    "Close these database connections before updating drivers: Prod MySQL, Stage PG",
    "Agent RPC error (-1): java.sql.SQLException: GBASEDBTSERVER 与 DBSERVERNAME 或 DBSERVERALIASES 不匹配。",
    "Kafka does not support unloading topics",
    "file does not exist: /tmp/missing.sqlite",
    "Please try again in 42s",
    "MySQL driver is not installed. Please install it from the Driver Manager.",
    "JRE 21 runtime is not installed. Please install it from the Driver Manager.",
    "System Java runtime was not found on PATH. Please install Java or choose a custom Java executable.",
    "Custom Java runtime path is empty. Please choose a Java executable.",
    "Agent requires Java 21, but DBX started it with an older Java runtime. Use DBX managed JRE 21 or select a Java 21 executable in Driver Manager. Extra.",
    "JDBC plugin is not installed. Install the optional JDBC plugin to use this connection.",
    "ai.configNameExists:My Config",
    "HTTP CONNECT proxy connection successful (200)",
    "SOCKS5 proxy connection successful",
    "SSH tunnel connection successful",
    "Proxy host is required.",
    "Proxy port is required.",
    "SSH host is required.",
    "Tunnel test is not supported for HTTP tunnel profiles.",
    "Proxy connection timed out (5s)",
    "Failed to connect to proxy: connection refused",
    "Proxy handshake failed (socks5): bad reply",
    "Proxy handshake timed out (10s)",
    "HTTP proxy CONNECT failed: 407",
    "Invalid SOCKS proxy version: 4",
    "SOCKS username or password is too long",
    "SOCKS proxy authentication failed",
    "SOCKS proxy rejected all supported auth methods",
    "SOCKS proxy selected unsupported auth method: 3",
    "Proxy host too long for SOCKS5 domain address",
    "SOCKS proxy connect rejected (code 5)",
    "Unsupported SOCKS bound address type: 9",
    "[claudeCodeNotInstalled] claude: command not found",
    "[claudeCodeNotInstalled]",
    "[unknownTag] detail",
    "Query failed\nDBX_AGENT_ERROR_DATA: {\"code\":1}",
    "Query failed\nDBX_AGENT_ERROR_DATA: not json",
    "Query failed\nDBX_AGENT_ERROR_DATA: [1]",
    "Failed to connect to proxy: line one\nline two",
  ];
  const backendErrors = backendErrorInputs.map((input) => ({ input, output: translateBackendError(t, input) }));

  return {
    generatedBy: "scripts/gpui/connection-parity.mjs",
    defaultForm: JSON.parse(JSON.stringify(defaultForm())),
    url,
    urlApply,
    placeholders,
    timeouts: timeoutCases,
    normalization: [...timeoutNormalization, ...scopeNormalization],
    passwordPrompt,
    errorHints,
    typeOptions,
    backendErrors,
    sfcSources,
    sfcSourceHashes,
  };
}

const isMain = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const outFlag = process.argv.indexOf("--out");
  const output = outFlag >= 0 ? resolve(process.argv[outFlag + 1]) : OUTPUT;
  const text = JSON.stringify(await buildFixture(), null, 2) + "\n";
  if (process.argv.includes("--check")) {
    const current = existsSync(output) ? readFileSync(output, "utf8") : null;
    if (current !== text) {
      console.error(`${output} is stale or missing.`);
      console.error("Regenerate: TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/connection-parity.mjs");
      process.exit(1);
    }
    console.log("connection-parity.json is up to date");
  } else {
    writeFileSync(output, text);
    console.log(`wrote ${output}`);
  }
}
