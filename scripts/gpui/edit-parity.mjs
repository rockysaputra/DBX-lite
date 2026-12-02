#!/usr/bin/env node
// Records how the Vue table-data editing layer behaves, as replayable cases for the GPUI port
// (crates/dbx-gpui/tests/edit_parity.rs, plan docs/superpowers/plans/2026-11-07-gpui-p2-6-edit-data.md).
// Every output comes from the real Vue code (paths relative to apps/desktop/src):
//
// - Pure modules, imported and called: lib/database/databaseTableDataCapabilities.ts,
//   lib/table/tableEditing.ts, lib/metadata/tableMetadataCache.ts (+ metadataLoadScope.ts),
//   lib/tabs/dataTabReuseMode.ts, lib/tabs/dataTabActivation.ts, lib/sidebar/dataTabOpenPolicy.ts,
//   lib/dataGrid/{dataGridConditionHistory, dataGridColumnFilter, dataGridCellCoercion, gridRowStatus,
//   dataGridSaveUi, dataGridToolbar, gridNewRowPlacement, dataGridClipboard, dataGridTemporalEditor,
//   dataGridBooleanColumn, dataGridDefaultPlaceholder, dataGridFilterBuilderPersistence}.ts,
//   composables/useDataGridFilterBuilder.ts and useDataGridExport.ts `defaultDataGridExportFileName`.
// - Composables and the query store, run with the backend API, the connection/settings stores and
//   the Tauri dialog replaced by recorders (the `vi.mock` setup of their Vue specs, see
//   parity-harness.mjs `stubModules`): composables/useDataGridEditor.ts (clone clears, pending
//   changes, the `prepareDataGridSave` options), useDataGridActions.ts (the `buildTableSelectSql` /
//   `buildSortedQuerySql` options), useDataGridExport.ts (which backend command an export item
//   calls) and stores/queryStore.ts `buildQueryMetadataPatch` (via `executeTabSql`).
//   Backend SQL builders are recorded as the options Vue sends; the Rust replay feeds the same
//   options to the dbx-core function Tauri calls (the SQL text itself comes from core).
// - DataGrid.vue script-local functions, compiled from their verbatim text and run against the
//   real modules (`buildGroupedWhere`, `buildStructuredWhereFromRules`, `filterSubmenu`,
//   `exportMenuItems`, `allFilterModeOptions`, `structuredFilterCacheKey/ScopeKey`). `sfcSourceHashes`
//   pins the text of the DataGrid.vue / composable code the port copies but that no case runs.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/edit-parity.mjs [--check]
import { join } from "node:path";
import { ROOT, evalSfcDeclaration, exportedNames, fixedClock, importVue, installLocalStorage, sfcDeclaration, sfcScript, sha256, strict, stubModules, writeOrCheck } from "./parity-harness.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/edit-parity.json");

process.env.TZ = "UTC";
fixedClock("2026-11-07T08:09:10Z");
const storage = installLocalStorage();

// ---------------------------------------------------------------------------------------------
// Module stubs (before any Vue import)
// ---------------------------------------------------------------------------------------------
let uuidCounter = 0;
stubModules({
  "lib/backend/api.ts": { names: exportedNames("lib/backend/api.ts") },
  "stores/connectionStore.ts": { names: ["useConnectionStore"], keep: true },
  "stores/settingsStore.ts": { names: ["useSettingsStore"], keep: true },
  "stores/historyStore.ts": { names: ["useHistoryStore"], keep: true },
  "stores/productionSafetyStore.ts": { names: ["useProductionSafetyStore"], keep: true },
  "composables/useExportTracker.ts": { names: ["useExportTracker"], keep: true },
  "lib/export/sqlInsertMode.ts": { names: ["showSqlInsertModeDialog"], keep: true },
  "lib/common/utils.ts": { names: ["uuid"], keep: true },
  "composables/useToast.ts": { names: ["useToast"], keep: true },
});
stubBare("@tauri-apps/plugin-dialog", ["save", "open", "message", "ask", "confirm"]);
stubBare("@tauri-apps/plugin-fs", ["writeTextFile", "writeFile", "readTextFile", "exists"]);

/** Bare-specifier stubs (npm packages), same routing as `stubModules`. */
function stubBare(specifier, names) {
  const lines = names.map((name) => `export const ${name} = (...args) => globalThis.__parity.call(${JSON.stringify(specifier)}, ${JSON.stringify(name)}, args);`);
  const url = `data:text/javascript,${encodeURIComponent(lines.join("\n"))}`;
  globalThis.__parityBare ??= new Map();
  globalThis.__parityBare.set(specifier, url);
}
{
  const { registerHooks } = await import("node:module");
  registerHooks({
    resolve(specifier, context, next) {
      const url = globalThis.__parityBare?.get(specifier);
      return url ? { url, format: "module", shortCircuit: true } : next(specifier, context);
    },
  });
}

const H = globalThis.__parity.handlers;
const calls = [];
/** API handlers the current case scripted; any other API call throws. */
let api = {};
H["lib/backend/api.ts"] = new Proxy(
  {},
  {
    get: (_, name) =>
      typeof name === "string" && api[name]
        ? (...args) => {
            calls.push({ fn: name, args: clone(args) });
            return api[name](...args);
          }
        : undefined,
  },
);
H["lib/common/utils.ts"] = { uuid: () => `uuid-${++uuidCounter}` };
H["composables/useToast.ts"] = {
  useToast: () => ({
    toast: (message, duration) => calls.push({ fn: "toast", args: [message, duration ?? null] }),
    dismissToast() {},
  }),
};
const editorSettings = {
  pageSize: 100,
  tableOpenPageSize: 100,
  autoCalculateTotalRows: false,
  generateSqlIncludeDatabaseName: false,
  infiniteScroll: false,
  queryResultMaxRowsEnabled: false,
  queryResultMaxRows: 10000,
  csvQuoteMode: "minimal",
  exportRowLimitEnabled: false,
  exportRowLimit: 0,
  globalDateTimeExportFormat: "",
  numericColumnRightAlign: true,
  dataGridExtractorOptions: { sql: { excludePrimaryKeysFromInsert: false, skipGeneratedColumns: true, skipComputedColumns: true } },
};
H["stores/settingsStore.ts"] = { useSettingsStore: () => settingsStore };
const settingsStore = new Proxy(
  { editorSettings },
  {
    get(target, key) {
      if (key === "editorSettings") return target.editorSettings;
      if (typeof key === "symbol" || key === "then" || key === "$id") return undefined;
      throw new Error(`settingsStore stand-in: read "${String(key)}"`);
    },
  },
);
let connection = {};
let identifierQuote;
const connectionStore = strict(
  {
    ensureConnected: async () => {},
    getConfig: () => connection,
    lookupLocalCompletionTables: () => [],
    recordConnectionLostError() {},
    connectionIdentifierQuote: () => identifierQuote,
    metadataGenerationFor: () => 0,
  },
  "connectionStore stand-in",
);
H["stores/connectionStore.ts"] = { useConnectionStore: () => connectionStore };
H["stores/historyStore.ts"] = { useHistoryStore: () => strict({ add() {} }, "historyStore stand-in") };
H["stores/productionSafetyStore.ts"] = { useProductionSafetyStore: () => strict({}, "productionSafetyStore stand-in") };
let trackerCount = 0;
H["composables/useExportTracker.ts"] = {
  useExportTracker: () =>
    strict(
      {
        addTask: (tableName, format, filePath) => ({ exportId: `export-${++trackerCount}`, tableName, format, filePath }),
        registerTaskCancelHandler() {},
        unregisterTaskCancelHandler() {},
        updateTableExportTask() {},
      },
      "exportTracker stand-in",
    ),
};
let sqlInsertModeChoice = { insertMode: "batch" };
H["lib/export/sqlInsertMode.ts"] = {
  showSqlInsertModeDialog: async (options) => {
    calls.push({ fn: "showSqlInsertModeDialog", args: clone([options ?? {}]) });
    return sqlInsertModeChoice;
  },
};
H["@tauri-apps/plugin-dialog"] = {
  save: async (options) => {
    calls.push({ fn: "save", args: clone([options]) });
    return `/exports/${options.defaultPath}`;
  },
};
H["@tauri-apps/plugin-fs"] = {
  writeTextFile: async (path, content) => {
    calls.push({ fn: "writeTextFile", args: [path, content] });
  },
};
// The app runs inside Tauri: `isTauriRuntime()` must be true, but nothing may invoke for real.
globalThis.__TAURI_INTERNALS__ = strict({}, "__TAURI_INTERNALS__ (a case reached the real Tauri invoke)");

function clone(value) {
  return value === undefined ? null : JSON.parse(JSON.stringify(value, (_k, v) => (v instanceof Set ? [...v] : v instanceof Map ? [...v.entries()] : v === undefined ? null : v)));
}

/** Runs `fn` with console output silenced (the stores log every step). */
async function quietly(fn) {
  const saved = { log: console.log, info: console.info, debug: console.debug, warn: console.warn, error: console.error };
  console.log = console.info = console.debug = console.warn = console.error = () => {};
  try {
    return await fn();
  } finally {
    Object.assign(console, saved);
  }
}

/** Closes every tab, so the store never evicts results to its (browser-only) result cache. */
const closeAll = (store) =>
  quietly(() => {
    for (const t of [...store.tabs]) store.closeTab(t.id, { force: true });
  });

const settle = async () => {
  for (let i = 0; i < 30; i++) await new Promise((r) => setTimeout(r, 0));
};

// ---------------------------------------------------------------------------------------------
// Shared inputs
// ---------------------------------------------------------------------------------------------
const col = (name, data_type = "varchar", extra = {}) => ({ name, data_type, is_nullable: true, column_default: null, is_primary_key: false, extra: null, comment: null, ...extra });
const pk = (name, data_type = "int", extra = {}) => col(name, data_type, { is_nullable: false, is_primary_key: true, ...extra });
const idx = (name, columns, extra = {}) => ({ name, columns, is_unique: false, is_primary: false, filter: null, ...extra });

const COLUMN_SETS = {
  singlePk: { columns: [pk("id"), col("name")], indexes: [idx("PRIMARY", ["id"], { is_unique: true, is_primary: true })] },
  compositePk: { columns: [pk("tenant_id"), pk("id", "bigint"), col("note", "text")], indexes: [] },
  noKey: { columns: [col("a"), col("b", "int")], indexes: [] },
  uniqueIndex: { columns: [col("email"), col("name")], indexes: [idx("ix_name", ["name"]), idx("ux_email", ["email"], { is_unique: true }), idx("ux_pair", ["email", "name"], { is_unique: true })] },
  filteredUnique: { columns: [col("code"), col("x")], indexes: [idx("ux_code_active", ["code"], { is_unique: true, filter: "active = 1" })] },
  tdengine: { columns: [pk("ts", "timestamp"), col("value", "double"), col("location", "binary", { extra: "TAG" })], indexes: [] },
};
const KEY_DBS = ["mysql", "postgres", "sqlite", "sqlserver", "oracle", "oceanbase-oracle", "xugu", "neo4j", "tdengine", "clickhouse", "hive", "influxdb", "victoriametrics", "mongodb", "redis", "duckdb", "dameng", null];
const TABLE_TYPES = [null, "TABLE", "BASE TABLE", "VIEW", "MATERIALIZED_VIEW", "STABLE"];
const u = (v) => (v === null ? undefined : v);

// ---------------------------------------------------------------------------------------------
// Task 1: capabilities and editability helpers, metadata scope, query metadata
// ---------------------------------------------------------------------------------------------
async function capabilityFixture() {
  const { DATABASE_TYPES } = await importVue("types/generated/databaseTypes.ts");
  const { getDatabaseCapability } = await importVue("lib/database/databaseCapabilities.ts");
  const te = await importVue("lib/table/tableEditing.ts");
  const dbs = [...DATABASE_TYPES, null];
  const known = KEY_DBS.filter((db) => db === null || DATABASE_TYPES.includes(db));

  const capability = dbs.map((db) => {
    const cap = getDatabaseCapability(u(db));
    return { dbType: db, tableData: { keylessRowPredicate: false, existingRowsReadonly: false, readonly: false, ...cap.tableData }, syntheticKey: cap.syntheticKey ?? null };
  });

  const editablePrimaryKeys = [];
  const rowIdentifier = [];
  for (const db of known)
    for (const [set, { columns, indexes }] of Object.entries(COLUMN_SETS))
      for (const tableType of TABLE_TYPES) {
        editablePrimaryKeys.push({ dbType: db, columnSet: set, tableType, keys: te.editablePrimaryKeys(u(db), columns, u(tableType)) });
        rowIdentifier.push({ dbType: db, columnSet: set, tableType, columns: te.editableRowIdentifierColumns(u(db), columns, indexes, u(tableType)) });
      }
  rowIdentifier.push({ dbType: "postgres", columnSet: "uniqueIndex", tableType: null, indexesOmitted: true, columns: te.editableRowIdentifierColumns("postgres", COLUMN_SETS.uniqueIndex.columns, undefined, undefined) });

  const KEY_LISTS = [[], ["id"], ["__DBX_ROWID"], ["__dbx_rowid"], ["__DBX_ELEMENT_ID"], ["tbname", "ts"], ["tbname", "ts", "id"], ["a", "b"]];
  const isEditable = [];
  const syntheticRowId = [];
  for (const db of known)
    for (const keys of KEY_LISTS)
      for (const tableType of [null, "TABLE", "VIEW", "SYSTEM VIEW", "EXTERNAL"]) {
        isEditable.push({
          dbType: db,
          primaryKeys: keys,
          tableType,
          editable: te.isTableDataEditable(u(db), keys, u(tableType)),
          canInsert: te.canInsertTableRows(u(db)),
          transaction: te.supportsDataGridTransaction(u(db)),
          keylessRowPredicate: te.usesKeylessRowPredicate(u(db)),
          canUseKeylessRowPredicate: te.canUseKeylessRowPredicate(u(db), keys),
          canDeleteExistingTdengineRows: te.canDeleteExistingTdengineRows(u(db), keys),
        });
        syntheticRowId.push({ dbType: db, primaryKeys: keys, tableType, include: te.shouldIncludeSyntheticRowId(u(db), keys, u(tableType)), usesKey: te.usesSyntheticRowIdKey(u(db), keys, u(tableType)) });
      }

  const canEditExisting = [];
  for (const db of known)
    for (const hive of [null, true, false])
      for (const keys of [null, [], ["id"]]) canEditExisting.push({ dbType: db, hiveTransactional: hive, primaryKeys: keys, editable: te.canEditExistingTableRows(u(db), u(hive), keys ?? undefined) });

  const hiddenColumn = [];
  for (const db of known)
    for (const column of ["__DBX_ROWID", "__dbx_rowid", "__DBX_ELEMENT_ID", "id"])
      for (const keys of [[], ["__DBX_ROWID"], ["__DBX_ELEMENT_ID"], ["id"]])
        for (const tableType of [null, "TABLE", "VIEW"]) hiddenColumn.push({ dbType: db, column, primaryKeys: keys, tableType, hidden: te.isHiddenGridColumn(u(db), column, keys, u(tableType)) });

  const readonlyColumn = [];
  const rcColumns = [pk("ts", "timestamp"), col("location", "binary", { extra: "TAG" }), col("region", "String", { extra: "partition_key" }), col("value", "double")];
  for (const db of ["tdengine", "clickhouse", "mysql", null])
    for (const column of ["tbname", "TBNAME", "ts", "location", "region", "value", "missing"])
      for (const keys of [["ts"], ["value"], []]) {
        const tdengine = te.isTdengineExistingRowReadonlyColumn(u(db), column, rcColumns);
        const clickhouse = te.isClickHouseExistingRowReadonlyColumn(u(db), column, keys, rcColumns);
        readonlyColumn.push({ dbType: db, column, primaryKeys: keys, tdengine, clickhouse, readonly: tdengine || clickhouse });
      }
  readonlyColumn.push({ dbType: "clickhouse", column: "region", primaryKeys: [], columnsOmitted: true, tdengine: false, clickhouse: te.isClickHouseExistingRowReadonlyColumn("clickhouse", "region", []), readonly: te.isClickHouseExistingRowReadonlyColumn("clickhouse", "region", []) });

  const tdengineRowIdentity = [];
  for (const db of ["tdengine", "mysql"])
    for (const keys of [[], ["tbname", "ts"], ["TS"]])
      for (const resultColumns of [["ts", "value"], ["TBNAME", "ts"], ["value", null]]) tdengineRowIdentity.push({ dbType: db, primaryKeys: keys, resultColumns, complete: te.hasCompleteTdengineRowIdentity(db, keys, resultColumns.map(u)) });

  return { capability, columnSets: COLUMN_SETS, editablePrimaryKeys, rowIdentifier, isEditable, canEditExisting, syntheticRowId, hiddenColumn, readonlyColumn, tdengineRowIdentity };
}

async function metaScopeFixture() {
  const { tableMetadataScope, TABLE_METADATA_CACHE_TTL_MS, tableMetadataToDataTabMeta } = await importVue("lib/metadata/tableMetadataCache.ts");
  const { metadataScopeKey } = await importVue("lib/metadata/metadataLoadScope.ts");
  const requests = [
    { connectionId: "c1", database: "app", schema: "public", tableName: "users", tableType: "TABLE", databaseType: "postgres" },
    { connectionId: "c1", database: "app", schema: "", tableName: "users", tableType: "TABLE", databaseType: "mysql" },
    { connectionId: "c1", database: "app", tableName: "users", databaseType: "mysql" },
    { connectionId: "c1", database: "app", schema: "dbo", tableName: "Orders", tableType: "VIEW", driverProfile: "sqlserver-legacy", databaseType: "sqlserver" },
    { connectionId: "c1", database: "app", schema: "s", tableName: "t", driverProfile: "", databaseType: "doris", catalog: "hive_cat" },
    { connectionId: "c2", database: "", schema: "main", tableName: "t 1", tableType: "MATERIALIZED_VIEW" },
    { connectionId: "c1", database: "app", schema: "public", tableName: "users", tableType: "table", databaseType: "postgres", catalog: "" },
  ];
  const meta = { schema: "public", tableName: "users", tableType: "TABLE", catalog: undefined, database: "app", columns: [pk("id")], indexes: [], primaryKeys: ["id"], cachedAt: 0 };
  return {
    ttlMs: TABLE_METADATA_CACHE_TTL_MS,
    cases: requests.map((request) => ({ request, scope: clone(tableMetadataScope(request)), key: metadataScopeKey(tableMetadataScope(request)) })),
    toDataTabMeta: [
      { overrides: null, meta: clone(tableMetadataToDataTabMeta(meta)) },
      { overrides: { schema: "other" }, meta: clone(tableMetadataToDataTabMeta(meta, { schema: "other" })) },
      { overrides: {}, meta: clone(tableMetadataToDataTabMeta(meta, {})) },
    ],
  };
}

// Editability analyses as dbx-core `analyze_editable_query_editability` serializes them (derived from
// crates/dbx-core/src/sql_editability.rs; the Rust replay asserts core still returns exactly these).
const qcol = (name, { quoted = false, qualifier, key, alias, star } = {}) => ({
  ...(star ? {} : { sourceName: name }),
  sourceNameQuoted: quoted,
  ...(qualifier ? { sourceQualifier: qualifier } : {}),
  ...(key ? { sourceKey: key } : {}),
  ...(star ? { star: true } : {}),
  resultName: star ? "*" : (alias ?? name),
  expression: star ? (qualifier ? `${qualifier}.*` : "*") : qualifier ? `${qualifier}.${quoted ? `"${name}"` : name}` : quoted ? `"${name}"` : name,
});
const analysis = (tableName, { schema, alias, star = false, columns = [], distinct = false, sources } = {}) => ({
  editable: true,
  analysis: {
    ...(schema ? { schema } : {}),
    schemaQuoted: false,
    tableName,
    tableNameQuoted: false,
    ...(alias ? { tableAlias: alias } : {}),
    selectStar: star,
    columns,
    ...(sources ? { sources, multiSource: true } : {}),
    ...(distinct ? { allowInsert: false } : {}),
    ...(distinct || sources ? { allowInsertDelete: false } : {}),
    ...(distinct ? { distinct: true } : {}),
  },
});
const notEditable = (reason) => ({ editable: false, reason });
const USERS = [pk("id"), col("name"), col("email", "varchar", { comment: "mail address" })];
const KEYLESS = [col("a"), col("b", "int")];
const ORDERS = [pk("id", "bigint", { comment: "order id" }), col("user_id", "int"), col("amount", "decimal(10,2)", { comment: "total" })];
const QUERY_META_CASES = [
  ["plain select", "mysql", "select id, name from users", ["id", "name"], analysis("users", { columns: [qcol("id"), qcol("name")] }), { users: USERS }],
  ["plain select all columns", "postgres", "select id, name, email from users", ["id", "name", "email"], analysis("users", { columns: [qcol("id"), qcol("name"), qcol("email")] }), { users: USERS }],
  ["schema qualified", "postgres", "select id, name from public.users", ["id", "name"], analysis("users", { schema: "public", columns: [qcol("id"), qcol("name")] }), { users: USERS }],
  ["star", "mysql", "select * from users", ["id", "name", "email"], analysis("users", { star: true }), { users: USERS }],
  ["star postgres", "postgres", "select * from users", ["id", "name", "email"], analysis("users", { star: true }), { users: USERS }],
  ["star plus column", "mysql", "select *, name from users", ["id", "name", "email", "name"], analysis("users", { columns: [qcol(null, { star: true, key: "users:0" }), qcol("name")] }), { users: USERS }],
  ["alias qualified", "mysql", "select u.id, u.name from users u", ["id", "name"], analysis("users", { alias: "u", columns: [qcol("id", { qualifier: "u", key: "u:0" }), qcol("name", { qualifier: "u", key: "u:0" })] }), { users: USERS }],
  ["alias star", "postgres", "select u.* from users u", ["id", "name", "email"], analysis("users", { alias: "u", star: true }), { users: USERS }],
  ["aliased column", "mysql", "select id, name as full_name from users", ["id", "full_name"], analysis("users", { columns: [qcol("id"), qcol("name", { alias: "full_name" })] }), { users: USERS }],
  ["aliased column postgres", "postgres", "select id, email as mail from users", ["id", "mail"], analysis("users", { columns: [qcol("id"), qcol("email", { alias: "mail" })] }), { users: USERS }],
  ["result label differs from the analysis", "mysql", "select id, name, name from users", ["id", "name", "name_1"], analysis("users", { columns: [qcol("id"), qcol("name"), qcol("name")] }), { users: USERS }],
  ["primary key missing", "mysql", "select name, email from users", ["name", "email"], analysis("users", { columns: [qcol("name"), qcol("email")] }), { users: USERS }],
  ["primary key missing postgres", "postgres", "select name from users", ["name"], analysis("users", { columns: [qcol("name")] }), { users: USERS }],
  ["keyless mysql", "mysql", "select a, b from logs", ["a", "b"], analysis("logs", { columns: [qcol("a"), qcol("b")] }), { logs: KEYLESS }],
  ["keyless postgres", "postgres", "select * from logs", ["a", "b"], analysis("logs", { star: true }), { logs: KEYLESS }],
  ["keyless clickhouse", "clickhouse", "select a, b from logs", ["a", "b"], analysis("logs", { columns: [qcol("a"), qcol("b")] }), { logs: KEYLESS }],
  ["keyless default capability", "hive", "select a from logs", ["a"], analysis("logs", { columns: [qcol("a")] }), { logs: KEYLESS }],
  ["distinct with key", "mysql", "select distinct id, name from users", ["id", "name"], analysis("users", { distinct: true, columns: [qcol("id"), qcol("name")] }), { users: USERS }],
  ["upper-case result columns", "mysql", "select ID, NAME from users", ["ID", "NAME"], analysis("users", { columns: [qcol("ID"), qcol("NAME")] }), { users: USERS }],
  ["oracle upper-folded", "oracle", "select id, name from users", ["ID", "NAME"], analysis("users", { columns: [qcol("id"), qcol("name")] }), { USERS: USERS.map((c) => ({ ...c, name: c.name.toUpperCase() })) }],
  ["sqlserver", "sqlserver", "select id, name from dbo.users", ["id", "name"], analysis("users", { schema: "dbo", columns: [qcol("id"), qcol("name")] }), { users: USERS }],
  ["sqlite", "sqlite", "select id, name from users", ["id", "name"], analysis("users", { columns: [qcol("id"), qcol("name")] }), { users: USERS }],
  [
    "join",
    "mysql",
    "select o.id, o.amount, u.name from orders o join users u on o.user_id = u.id",
    ["id", "amount", "name"],
    analysis("orders", {
      alias: "o",
      columns: [qcol("id", { qualifier: "o", key: "o:0" }), qcol("amount", { qualifier: "o", key: "o:0" }), qcol("name", { qualifier: "u", key: "u:1" })],
      sources: [
        { key: "o:0", schemaQuoted: false, tableName: "orders", tableNameQuoted: false, alias: "o" },
        { key: "u:1", schemaQuoted: false, tableName: "users", tableNameQuoted: false, alias: "u" },
      ],
    }),
    { orders: ORDERS, users: USERS },
  ],
  ["cte", "mysql", "with x as (select 1) select * from x", ["1"], notEditable("cte"), {}],
  ["group by", "postgres", "select name, count(*) from users group by name", ["name", "count"], notEditable("aggregation"), {}],
  ["union", "mysql", "select id from a union select id from b", ["id"], notEditable("set-operation"), {}],
  ["not a select", "mysql", "show tables", ["Tables_in_app"], notEditable("not-select"), {}],
  ["no table", "postgres", "select 1", ["?column?"], notEditable("no-table"), {}],
  ["computed column is read-only", "mysql", "select id, name, id + 1 from users", ["id", "name", "id + 1"], analysis("users", { columns: [qcol("id"), qcol("name"), { sourceNameQuoted: false, resultName: "id + 1", expression: "id + 1" }] }), { users: USERS }],
  ["complex source", "mysql", "select * from (select 1 as id) t", ["id"], notEditable("complex-source"), {}],
  ["metadata unavailable", "mysql", "select id, name from missing", ["id", "name"], analysis("missing", { columns: [qcol("id"), qcol("name")] }), { missing: "error" }],
];

async function queryMetaFixture() {
  const { createPinia, setActivePinia } = await import("pinia");
  const { clearTableMetadataCache } = await importVue("lib/metadata/tableMetadataCache.ts");
  setActivePinia(createPinia());
  const { useQueryStore } = await importVue("stores/queryStore.ts");
  const store = useQueryStore();
  const out = [];
  for (const [name, dbType, sql, resultColumns, editability, tables] of QUERY_META_CASES) {
    clearTableMetadataCache();
    await closeAll(store);
    connection = { id: "c1", name: "Conn", db_type: dbType, database: "app", query_timeout_secs: 30 };
    identifierQuote = undefined;
    const getColumnsCalls = [];
    api = {
      analyzeEditableQueryEditability: async () => clone(editability),
      getColumns: async (connectionId, database, schema, table, catalog) => {
        getColumnsCalls.push({ connectionId, database, schema, table, catalog: catalog ?? null });
        const found = tables[table];
        if (found === "error" || (!found && Object.keys(tables).length)) throw new Error(`no table ${table}`);
        return clone(found ?? []);
      },
      listIndexes: async () => [],
      listObjects: async () => [],
      prepareQueryPaginationExecutionPlan: async (o) => ({ sqlToExecute: o.sql, useAgentResultSession: false }),
      executeMulti: async () => [{ columns: resultColumns, rows: [resultColumns.map((_, i) => i)], affected_rows: 0, execution_time_ms: 1 }],
      executeQuery: async () => ({ columns: resultColumns, rows: [resultColumns.map((_, i) => i)], affected_rows: 0, execution_time_ms: 1 }),
      saveOpenTabsState: async () => {},
      closeQuerySession: async () => {},
      closeClientConnectionSession: async () => {},
      buildDataGridCountSql: async () => "SELECT COUNT(*)",
    };
    const tab = await quietly(async () => {
      const id = store.createTab("c1", "app", `Query ${name}`, "query", undefined, undefined, undefined, { forceNew: true });
      await store.executeTabSql(id, sql);
      await settle();
      return store.tabs.find((t) => t.id === id);
    });
    const tm = tab.tableMeta;
    out.push({
      name,
      dbType,
      sql,
      database: "app",
      resultColumns,
      editability,
      tables: Object.fromEntries(Object.entries(tables).map(([k, v]) => [k, v === "error" ? null : v])),
      getColumnsCalls,
      patch: {
        editabilityReason: tab.queryEditabilityReason ?? null,
        // The grid edits a query result when the patch carries an analysis and no reason
        // (`querySourceColumns` is absent for SELECT *: every result column is its own source).
        editable: !tab.queryEditabilityReason && !!tab.queryAnalysis,
        tableMeta: tm ? { database: tm.database ?? null, schema: tm.schema ?? null, tableName: tm.tableName, tableType: tm.tableType ?? null, primaryKeys: tm.primaryKeys, columns: tm.columns.map((c) => c.name) } : null,
        sourceColumns: tab.querySourceColumns ? tab.querySourceColumns.map((c) => c ?? null) : null,
        columnComments: tab.resultColumnComments ? tab.resultColumnComments.map((c) => c ?? null) : null,
        displaySourceColumns: tab.queryDisplaySourceColumns ? clone(tab.queryDisplaySourceColumns) : null,
        multiSource: !!tab.queryAnalysis?.multiSource,
        allowInsert: tab.queryAnalysis?.allowInsert ?? null,
      },
    });
  }
  return out;
}

// ---------------------------------------------------------------------------------------------
// Task 2: open policy, table select SQL options
// ---------------------------------------------------------------------------------------------
async function openPolicyFixture() {
  const { normalizeDataTabReuseMode, DATA_TAB_REUSE_MODES, DEFAULT_DATA_TAB_REUSE_MODE } = await importVue("lib/tabs/dataTabReuseMode.ts");
  const { dataTableDoubleClickAction, canActivateExistingDataTableTab } = await importVue("lib/tabs/dataTabActivation.ts");
  const policy = await importVue("lib/sidebar/dataTabOpenPolicy.ts");
  const reuseMode = [];
  for (const value of [...DATA_TAB_REUSE_MODES, "SAME-TABLE", "", null, 3])
    for (const legacy of [null, true, false, "yes"]) reuseMode.push({ value, legacy, mode: normalizeDataTabReuseMode(u(value), u(legacy)) });

  const tab = (id, extra = {}) => ({ id, mode: "data", connectionId: "c1", database: "app", title: "users", tableMeta: { tableName: "users", schema: "public", columns: [], primaryKeys: [] }, ...extra });
  const tabs = [
    tab("t-query", { mode: "query", title: "users" }),
    tab("t-other-db", { database: "other" }),
    tab("t-orders", { title: "orders", tableMeta: { tableName: "orders", schema: "public", columns: [], primaryKeys: [] } }),
    tab("t-users", { schema: "public" }),
    tab("t-pinned", { title: "audit", tableMeta: { tableName: "audit", schema: "public", columns: [], primaryKeys: [] }, pinned: true }),
    tab("t-dirty", { title: "audit2", tableMeta: { tableName: "audit2", schema: "public", columns: [], primaryKeys: [] }, pendingDataChangeCount: 2 }),
    tab("t-cat", { title: "facts", catalog: "hive", tableMeta: { tableName: "facts", schema: "s", catalog: "hive", columns: [], primaryKeys: [] } }),
    tab("t-noschema", { title: "plain", tableMeta: undefined }),
    tab("t-exec", { title: "busy", tableMeta: { tableName: "busy", schema: "public", columns: [], primaryKeys: [] }, isExecuting: true }),
  ];
  const targets = [
    { connectionId: "c1", database: "app", schema: "public", tableName: "users" },
    { connectionId: "c1", database: "app", schema: "public", tableName: "orders" },
    { connectionId: "c1", database: "app", schema: "public", tableName: "missing" },
    { connectionId: "c1", database: "app", tableName: "plain" },
    { connectionId: "c1", database: "app", schema: "s", catalog: "hive", tableName: "facts" },
    { connectionId: "c1", database: "app", schema: "s", tableName: "facts" },
    { connectionId: "c2", database: "app", schema: "public", tableName: "users" },
  ];
  const findExistingDataTab = [];
  for (const target of targets)
    for (const openMode of ["default", "new-tab"])
      for (const reuse of DATA_TAB_REUSE_MODES)
        for (const activeTabId of [null, "t-orders", "t-pinned", "t-dirty", "t-exec", "t-other-db", "t-cat"]) {
          const hit = policy.findExistingDataTabCandidate(tabs, target, { openMode, reuseMode: reuse, activeTabId });
          findExistingDataTab.push({ target, openMode, reuseMode: reuse, activeTabId, match: hit ? { tabId: hit.tab.id, match: hit.match } : null });
        }
  const canApplyMetadata = targets.flatMap((target) => tabs.map((t) => ({ tabId: t.id, target, canApply: policy.canApplyDataTabMetadata(t, target) })));
  const needsRefresh = [
    [{ tableMeta: undefined }, 0],
    [{ tableMeta: { tableName: "t", columns: [] }, tableMetaUpdatedAt: 0 }, 0],
    [{ tableMeta: { tableName: "t", columns: [pk("id")] } }, 0],
    [{ tableMeta: { tableName: "t", columns: [pk("id")] }, tableMetaUpdatedAt: 1000 }, 30999],
    [{ tableMeta: { tableName: "t", columns: [pk("id")] }, tableMetaUpdatedAt: 1000 }, 31000],
  ].map(([t, now]) => ({ tab: t, maxAgeMs: 30000, now, needsRefresh: policy.dataTabMetadataNeedsRefresh(t, 30000, now) }));

  const RESULT = { columns: ["a"], rows: [[1]] };
  const activation = [
    ["no tab", undefined],
    ["executing", { isExecuting: true }],
    ["error result", { result: { ...RESULT, execution_error: true } }],
    ["result", { result: RESULT }],
    ["results list", { results: [RESULT] }],
    ["empty", {}],
  ];
  const doubleClickAction = [];
  for (const [name, t] of activation)
    for (const click of ["single", "double"])
      for (const reuse of DATA_TAB_REUSE_MODES) doubleClickAction.push({ tab: name, tabState: t ?? null, activation: click, reuseMode: reuse, action: dataTableDoubleClickAction(t, click, reuse), canActivate: t ? canActivateExistingDataTableTab(t) : null });

  return { reuseMode, defaultReuseMode: DEFAULT_DATA_TAB_REUSE_MODE, findExistingDataTab: { tabs, cases: findExistingDataTab, canApplyMetadata, needsRefresh }, doubleClickAction };
}

/** The data-grid actions (UA) inside a component setup, on the real query store. */
async function dataGridActions() {
  const { createPinia, setActivePinia } = await import("pinia");
  const { computed } = await import("vue");
  const pinia = createPinia();
  setActivePinia(pinia);
  const { useQueryStore } = await importVue("stores/queryStore.ts");
  const { useDataGridActions } = await importVue("composables/useDataGridActions.ts");
  const { default: i18n } = await importVue("i18n/index.ts");
  const { runInSetup } = await import("./parity-harness.mjs");
  const store = useQueryStore();
  const actions = await runInSetup(() => useDataGridActions(computed(() => store.tabs.find((t) => t.id === store.activeTabId))), [pinia, i18n]);
  return { store, actions };
}

const baseApi = (resultColumns) => ({
  buildTableSelectSql: async () => "SELECT 1",
  buildSortedQuerySql: async () => ({ ok: true, sql: "SELECT 2" }),
  prepareQueryPaginationExecutionPlan: async (o) => ({ sqlToExecute: o.sql, useAgentResultSession: false }),
  executeMulti: async () => [{ columns: resultColumns, rows: [resultColumns.map((_, i) => i)], affected_rows: 0, execution_time_ms: 1 }],
  executeQuery: async () => ({ columns: resultColumns, rows: [resultColumns.map((_, i) => i)], affected_rows: 0, execution_time_ms: 1 }),
  analyzeEditableQueryEditability: async () => notEditable("no-table"),
  getColumns: async () => [],
  listIndexes: async () => [],
  listObjects: async () => [],
  saveOpenTabsState: async () => {},
  closeQuerySession: async () => {},
  closeClientConnectionSession: async () => {},
  buildDataGridCountSql: async () => "SELECT COUNT(*)",
});

const TABLE_SELECT_CASES = [
  ["mysql page 1", { db_type: "mysql" }, { schema: undefined, tableName: "users", columns: USERS, primaryKeys: ["id"] }, { offset: 0, limit: 100 }],
  ["mysql page 3 with where and order", { db_type: "mysql" }, { tableName: "users", columns: USERS, primaryKeys: ["id"] }, { offset: 200, limit: 100, whereInput: "name like 'a%'", orderBy: "`id` DESC" }],
  ["postgres schema", { db_type: "postgres" }, { schema: "public", tableName: "users", columns: USERS, primaryKeys: ["id"] }, { offset: 0, limit: 50 }],
  ["no metadata columns uses SELECT *", { db_type: "postgres" }, { schema: "public", tableName: "users", columns: [], primaryKeys: [] }, { offset: 0, limit: 100 }],
  ["sqlserver top", { db_type: "sqlserver" }, { schema: "dbo", tableName: "Orders", columns: ORDERS, primaryKeys: ["id"] }, { offset: 100, limit: 100 }],
  ["oracle keyless table without synthetic key", { db_type: "oracle" }, { schema: "HR", tableName: "LOGS", tableType: "TABLE", columns: KEYLESS, primaryKeys: [] }, { offset: 0, limit: 100 }],
  ["oracle ROWID key includes ROWID", { db_type: "oracle" }, { schema: "HR", tableName: "LOGS", tableType: "TABLE", columns: KEYLESS, primaryKeys: ["__DBX_ROWID"] }, { offset: 0, limit: 100 }],
  ["oracle view skips ROWID", { db_type: "oracle" }, { schema: "HR", tableName: "V_LOGS", tableType: "VIEW", columns: KEYLESS, primaryKeys: [] }, { offset: 0, limit: 100 }],
  ["xugu cold cache ROWID", { db_type: "xugu" }, { schema: "SYSDBA", tableName: "T", columns: KEYLESS, primaryKeys: [] }, { offset: 0, limit: 100 }],
  ["identifier quote", { db_type: "mysql", identifierQuote: '"' }, { tableName: "users", columns: USERS, primaryKeys: ["id"] }, { offset: 0, limit: 100 }],
  ["driver profile", { db_type: "postgres", driver_profile: "cockroachdb" }, { schema: "public", tableName: "users", columns: USERS, primaryKeys: ["id"] }, { offset: 0, limit: 100 }],
  ["include database name", { db_type: "mysql", includeDatabaseName: true }, { tableName: "users", columns: USERS, primaryKeys: ["id"], database: "app" }, { offset: 0, limit: 100 }],
  ["mysql large values", { db_type: "mysql" }, { tableName: "docs", columns: [pk("id"), col("body", "longtext"), col("blob", "longblob")], primaryKeys: ["id"] }, { offset: 0, limit: 100 }],
  ["victoriametrics", { db_type: "victoriametrics" }, { tableName: "up", columns: [], primaryKeys: [] }, { offset: 0, limit: 100 }],
  ["catalog", { db_type: "doris" }, { schema: "s", catalog: "hive", tableName: "facts", columns: KEYLESS, primaryKeys: [] }, { offset: 0, limit: 100 }],
];

async function tableSelectFixture(store, actions) {
  const tableSelectSql = [];
  for (const [name, conn, meta, page] of TABLE_SELECT_CASES) {
    connection = { id: "c1", name: "Conn", database: "app", query_timeout_secs: 30, ...conn };
    identifierQuote = conn.identifierQuote;
    editorSettings.generateSqlIncludeDatabaseName = !!conn.includeDatabaseName;
    await closeAll(store);
    api = baseApi(meta.columns.map((c) => c.name));
    calls.length = 0;
    await quietly(async () => {
      const id = store.createTab("c1", "app", meta.tableName, "data", meta.schema, undefined, meta.catalog, { forceNew: true });
      store.setTableMeta(id, { database: "app", ...meta });
      await actions.onPaginate(id, page.offset, page.limit, page.whereInput, page.orderBy);
      await settle();
    });
    const built = calls.filter((c) => c.fn === "buildTableSelectSql").map((c) => c.args[0]);
    tableSelectSql.push({ name, connection: conn, tableMeta: meta, page, options: built[0] ?? null, calls: built.length, executedSql: calls.find((c) => c.fn === "executeMulti" || c.fn === "executeQuery")?.args?.[2] ?? null });
  }
  editorSettings.generateSqlIncludeDatabaseName = false;
  return tableSelectSql;
}

// ---------------------------------------------------------------------------------------------
// Task 3: condition history, where combination, database sort
// ---------------------------------------------------------------------------------------------
async function conditionFixture() {
  const h = await importVue("lib/dataGrid/dataGridConditionHistory.ts");
  const { combineWhereInputs } = await importVue("lib/dataGrid/dataGridColumnFilter.ts");
  const { normalizeWhereInput } = await importVue("lib/table/tableSelectSql.ts");
  const scope = { connectionId: "c1", database: "app", schema: "public", tableName: "users" };
  const scopes = [scope, { connectionId: "c1", database: "app", tableName: "users" }, {}, { connectionId: "c\u00011", database: "a b", schema: "", tableName: "T" }];
  const keys = scopes.flatMap((s) => ["where", "orderBy"].map((kind) => ({ kind, scope: s, key: h.dataGridConditionHistoryScopeKey(kind, s) })));

  storage.removeItem("dbx-data-grid-condition-history");
  const ops = [];
  const step = (op, kind, value, s = scope) => {
    const result = op === "remember" ? h.rememberDataGridConditionHistory(kind, s, value) : op === "forget" ? h.forgetDataGridConditionHistory(kind, s, value) : h.loadDataGridConditionHistory(kind, s, value);
    ops.push({ op, kind, value: value ?? null, scope: s, result: [...result], stored: storage.getItem("dbx-data-grid-condition-history") });
  };
  step("remember", "where", "id = 1");
  step("remember", "where", "  name = 'x';;  ");
  step("remember", "where", "ID = 1");
  step("remember", "where", "");
  step("remember", "where", undefined);
  step("remember", "orderBy", "id desc");
  step("load", "where", "");
  step("load", "where", "NAME");
  step("load", "where", " id ; ");
  for (let i = 0; i < 22; i++) step("remember", "where", `c${i} = ${i}`);
  step("load", "where", "c1");
  step("forget", "where", "C21 = 21");
  step("forget", "where", "nope");
  step("forget", "orderBy", "id DESC");
  step("load", "orderBy", "");
  step("remember", "where", "x = 1", scopes[1]);
  storage.setItem("dbx-data-grid-condition-history", "{not json");
  step("load", "where", "");
  storage.setItem("dbx-data-grid-condition-history", JSON.stringify({ version: 2, scopes: {} }));
  step("load", "where", "");
  storage.removeItem("dbx-data-grid-condition-history");

  const WHERE_INPUTS = [undefined, "", "  ", "id = 1", "where id = 1", "WHERE  id = 1;", "id = 1;;", "wherever = 1", " a = 1 or b = 2 ", "where"];
  const combineWhere = [];
  for (const manual of WHERE_INPUTS) for (const structured of [undefined, "", "x > 2", "WHERE (a) OR (b);"]) combineWhere.push({ manual: manual ?? null, structured: structured ?? null, combined: combineWhereInputs(manual, structured) ?? null });
  return { conditionHistory: { storageKey: "dbx-data-grid-condition-history", maxEntries: 20, keys, ops }, combineWhere, normalizeWhere: WHERE_INPUTS.map((input) => ({ input: input ?? null, normalized: normalizeWhereInput(input) })) };
}

async function sortFixture(store, actions) {
  const sortedQuerySql = [];
  const dataTabCases = [
    ["data asc", { db_type: "mysql" }, "name", 1, "asc"],
    ["data desc postgres", { db_type: "postgres" }, "email", 2, "desc"],
    ["data clear", { db_type: "mysql" }, "name", 1, null],
    ["data neo4j", { db_type: "neo4j" }, "name", 1, "asc"],
    ["data quote", { db_type: "mysql", identifierQuote: '"' }, "name", 1, "desc"],
    ["data sqlserver", { db_type: "sqlserver" }, "name", 1, "asc"],
  ];
  for (const [name, conn, column, index, direction] of dataTabCases) {
    connection = { id: "c1", name: "Conn", database: "app", query_timeout_secs: 30, ...conn };
    identifierQuote = conn.identifierQuote;
    await closeAll(store);
    api = baseApi(USERS.map((c) => c.name));
    calls.length = 0;
    let tab;
    await quietly(async () => {
      const id = store.createTab("c1", "app", "users", "data", "public", undefined, undefined, { forceNew: true });
      store.setTableMeta(id, { database: "app", schema: "public", tableName: "users", columns: USERS, primaryKeys: ["id"] });
      tab = store.tabs.find((t) => t.id === id);
      await actions.onSort(id, column, index, direction, "id > 0", "database");
      await settle();
    });
    const built = calls.find((c) => c.fn === "buildTableSelectSql")?.args[0] ?? null;
    sortedQuerySql.push({ name, mode: "data", connection: conn, column, columnIndex: index, direction, whereInput: "id > 0", orderByInput: tab.orderByInput ?? null, tableSelectOptions: built });
  }
  const queryCases = [
    ["query asc", { db_type: "mysql" }, "select id, name from users", ["id", "name"], "name", 1, "asc"],
    ["query desc postgres", { db_type: "postgres" }, "select * from users where id > 3", ["id", "name", "email"], "email", 2, "desc"],
    ["query clear", { db_type: "mysql" }, "select id, name from users", ["id", "name"], "name", 1, null],
    ["query sqlserver", { db_type: "sqlserver" }, "select top 10 id, name from dbo.users", ["id", "name"], "id", 0, "desc"],
  ];
  for (const [name, conn, sql, columns, column, index, direction] of queryCases) {
    connection = { id: "c1", name: "Conn", database: "app", query_timeout_secs: 30, ...conn };
    identifierQuote = undefined;
    await closeAll(store);
    api = baseApi(columns);
    let executed;
    await quietly(async () => {
      const id = store.createTab("c1", "app", `Q ${name}`, "query", undefined, undefined, undefined, { forceNew: true });
      store.updateSql(id, sql);
      await store.executeTabSql(id, sql);
      await settle();
      calls.length = 0;
      await actions.onSort(id, column, index, direction, undefined, "database");
      await settle();
      executed = calls.filter((c) => c.fn === "executeMulti" || c.fn === "executeQuery").map((c) => c.args[2] ?? c.args[1]);
    });
    const built = calls.find((c) => c.fn === "buildSortedQuerySql")?.args[0] ?? null;
    sortedQuerySql.push({ name, mode: "query", connection: conn, sql, resultColumns: columns, column, columnIndex: index, direction, sortedOptions: built, executedSql: executed.length ? clone(executed) : null });
  }
  return sortedQuerySql;
}

// ---------------------------------------------------------------------------------------------
// Task 4: pending changes, coercion, placement, paste, save options and toolbar rules
// ---------------------------------------------------------------------------------------------
const COERCION_CASES = [
  // [name, value, oldValue, dbType, dataType, options]
  ["empty over NULL stays NULL", "", null, "mysql", "varchar"],
  ["empty over NULL preserved", "", null, "mysql", "varchar", { preserveEmptyString: true }],
  ["empty over text", "", "x", "mysql", "varchar"],
  ["empty as NULL", "", "x", "mysql", "varchar", { emptyStringAsNull: true }],
  ["text", "hello", "x", "postgres", "text"],
  ["int", "42", 1, "postgres", "integer"],
  ["int with spaces", " 42 ", 1, "postgres", "int4"],
  ["negative float", "-3.5", 1, "mysql", "double"],
  ["exponent", "1e3", 1, "mysql", "float"],
  ["not a number in int column", "abc", 1, "mysql", "int"],
  ["grouped thousands", "1,234,567", 1, "mysql", "int"],
  ["grouped decimal", "1,234.5", 1, "mysql", "double"],
  ["single comma en", "1,234", 1, "mysql", "int", { numberFormat: { groupSeparator: ",", decimalSeparator: "." } }],
  ["single comma de", "1,234", 1, "mysql", "double", { numberFormat: { groupSeparator: ".", decimalSeparator: "," } }],
  ["single comma unknown", "1,234", 1, "mysql", "int", { numberFormat: {} }],
  ["grouped with exponent", "1,234,567e2", 1, "mysql", "double"],
  ["bigint above 2^53", "9007199254740993", 1, "postgres", "bigint"],
  ["bigint safe", "9007199254740991", 1, "postgres", "bigint"],
  ["int8 negative big", "-9223372036854775808", 1, "postgres", "int8"],
  ["bigint unchanged text keeps old", "9007199254740993", "9007199254740993", "postgres", "bigint"],
  ["decimal keeps text", "12.3400", 1, "mysql", "decimal(10,4)"],
  ["numeric keeps text", "1", 1, "postgres", "numeric"],
  ["money keeps text", "10.50", 1, "sqlserver", "money"],
  ["float many digits", "0.1234567890123456789", 1, "postgres", "double precision"],
  ["int too big for double", "123456789012345678901", 1, "mysql", "int"],
  ["untyped sampled number", "7", 3, "mysql", ""],
  ["untyped sampled text", "7", "3", "mysql", ""],
  ["untyped sampled boolean", "false", true, "postgres", ""],
  ["boolean true", "true", false, "postgres", "boolean"],
  ["boolean TRUE", " TRUE ", false, "postgres", "bool"],
  ["boolean 1", "1", false, "postgres", "boolean"],
  ["boolean 0", "0", true, "postgres", "boolean"],
  ["boolean yes", "yes", true, "postgres", "boolean"],
  ["sqlserver bit 1", "1", false, "sqlserver", "bit"],
  ["mysql bit(1) true", "true", 0, "mysql", "bit(1)"],
  ["mysql tinyint(1) 1 stays number", "1", 0, "mysql", "tinyint(1)"],
  ["mysql tinyint(1) true", "true", 0, "mysql", "tinyint(1)"],
  ["postgres bit not boolean", "1", "0", "postgres", "bit"],
  ["pg array literal", "{1,2,3}", [1], "postgres", "int4[]"],
  ["pg array json", "[1, 2]", [1], "postgres", "_int4"],
  ["pg array text with quotes", '{"a b","c\\"d",NULL}', ["x"], "postgres", "text[]"],
  ["pg array nested", "{{1,2},{3,4}}", [[1]], "postgres", "integer[][]"],
  ["pg array bigint text", "{9007199254740993,1}", [1], "postgres", "_int8"],
  ["pg array unchanged keeps old", "{1,2}", [1, 2], "postgres", "int4[]"],
  ["pg array invalid", "{1,2", [1], "postgres", "int4[]"],
  ["pg array booleans", "{true,FALSE}", [true], "postgres", "bool[]"],
  ["pg array type no old", "{a,b}", null, "postgres", "ARRAY"],
  ["mysql array type ignored", "{1,2}", "x", "mysql", "json"],
  ["mysql blob text edit", "héllo", "0x6869", "mysql", "blob"],
  ["mysql blob unchanged", "hi", "0x6869", "mysql", "longblob"],
  ["mysql blob not text", "abc", "0x00ff", "mysql", "blob"],
  ["postgres bytea untouched", "abc", "0x6869", "postgres", "bytea"],
  ["smart quotes json object", "{“a”: 1}", "{}", "mysql", "json"],
  ["smart quotes valid json kept", '{"a": "“q”"}', "{}", "mysql", "json"],
  ["smart quotes not json", "“hello”", "x", "mysql", "text"],
  ["smart quotes array", "[＂x＂]", "[]", "mysql", "json"],
  ["no column info", "12", "x", "mysql", undefined],
  ["no column info sampled number", "12", 1, "mysql", undefined],
  ["plus sign int", "+5", 1, "postgres", "integer"],
  ["leading dot", ".5", 1, "postgres", "real"],
  ["hex text in int column", "0x10", 1, "mysql", "int"],
  ["infinity text", "Infinity", 1, "postgres", "double precision"],
  ["number spaces inside", "1 000", 1, "postgres", "integer"],
];

async function coercionFixture() {
  const { coerceDataGridCellValue, dataGridCellEditorText, dataGridCellDisplayText } = await importVue("lib/dataGrid/dataGridCellCoercion.ts");
  const numberFormat = { groupSeparator: ",", decimalSeparator: "." };
  const coercion = COERCION_CASES.map(([name, value, oldValue, dbType, dataType, options = {}]) => {
    const input = { value, oldValue, databaseType: dbType, columnInfo: dataType === undefined ? undefined : { data_type: dataType }, numberFormat, ...options };
    const out = coerceDataGridCellValue(input);
    return { name, value, oldValue, dbType, dataType: dataType ?? null, numberFormat: input.numberFormat, preserveEmptyString: !!options.preserveEmptyString, emptyStringAsNull: !!options.emptyStringAsNull, result: out, resultIsOldValue: out === oldValue && typeof oldValue === "object" && oldValue !== null };
  });
  const EDITOR_TEXT = [
    [null, "mysql", "varchar"],
    ["x", "mysql", "varchar"],
    [42, "postgres", "int"],
    [true, "postgres", "boolean"],
    [{ a: [1, "b"] }, "postgres", "jsonb"],
    [[1, "a b", null, true, [2]], "postgres", "text[]"],
    [["", "NULL", 'q"', "x\\y"], "postgres", "_text"],
    [[1, 2], "mysql", "json"],
    ["0x6869", "mysql", "blob"],
    ["0x00ff", "mysql", "blob"],
  ].map(([value, dbType, dataType]) => ({ value, dbType, dataType, text: dataGridCellEditorText({ value, databaseType: dbType, columnInfo: { data_type: dataType } }) }));
  const DISPLAY_TEXT = [
    ["2024-01-02 03:04:05.1", "postgres", "timestamp"],
    ["2024-01-02 03:04:05.12+08:00", "postgres", "timestamp with time zone"],
    ["2024-01-02 03:04:05.123", "postgres", "timestamp(3)"],
    ["2024-01-02T00:00:00", "oracle", "DATE"],
    ["2024-01-02T10:11:12.5Z", "oracle", "date"],
    ["2024-01-02", "oceanbase-oracle", "DATE"],
    ["bad", "oracle", "DATE"],
    [[1, 2], "postgres", "int[]"],
    ["x", "mysql", "varchar"],
  ].map(([value, dbType, dataType]) => ({ value, dbType, dataType, text: dataGridCellDisplayText({ value, databaseType: dbType, columnInfo: { data_type: dataType } }) ?? null }));
  return { coercion, editorText: EDITOR_TEXT, displayText: DISPLAY_TEXT };
}

async function statusFixture() {
  const s = await importVue("lib/dataGrid/gridRowStatus.ts");
  const statuses = ["clean", "edited", "new", "deleted", "draft"];
  const filters = ["all", "changed", "edited", "new", "deleted"];
  const statusFilter = {
    matches: statuses.flatMap((status) => filters.map((filter) => ({ status, filter, matches: s.matchesRowStatusFilter(status, filter) }))),
    afterAddingRow: filters.map((filter) => ({ filter, next: s.rowStatusFilterAfterAddingRow(filter) })),
  };
  const canDelete = [];
  for (let bits = 0; bits < 64; bits++) {
    const o = { editable: !!(bits & 1), isDraft: !!(bits & 2), isDeleted: !!(bits & 4), isNew: !!(bits & 8), canEditExistingRows: !!(bits & 16), isSavingNewRow: !!(bits & 32) };
    canDelete.push({ ...o, canDelete: s.canDeleteGridRowItem(o) });
  }
  const quickEntry = [];
  for (let bits = 0; bits < 16; bits++)
    for (const filter of filters) {
      const o = { editable: !!(bits & 1), hasInsertTarget: !!(bits & 2), quickEntryEnabled: !!(bits & 4), hasPendingChanges: !!(bits & 8), rowStatusFilter: filter };
      quickEntry.push({ ...o, show: s.shouldShowQuickEntryDraftRow(o) });
    }
  const cellDetail = [true, false].flatMap((canEditCell) => [true, false].map((isDraft) => ({ canEditCell, isDraft, canEdit: s.canEditGridCellDetail({ canEditCell, isDraft }) })));
  const selectionValue = [true, false].flatMap((isDraft) => [undefined, true, false].map((allowDraft) => ({ isDraft, allowDraft: allowDraft ?? null, canApply: s.canApplyGridSelectionValue({ isDraft, allowDraft }) })));
  return { statusFilter, rowStatus: { canDelete, quickEntry, cellDetail, selectionValue } };
}

async function toolbarRulesFixture() {
  const ui = await importVue("lib/dataGrid/dataGridSaveUi.ts");
  const { dataGridDeleteRowToolbarState } = await importVue("lib/dataGrid/dataGridToolbar.ts");
  const { DATABASE_TYPES } = await importVue("types/generated/databaseTypes.ts");
  const saveActionMode = [];
  for (const useTransaction of [true, false]) for (const pendingChangeCount of [0, 3]) saveActionMode.push({ useTransaction, pendingChangeCount, ...ui.dataGridSaveActionMode({ useTransaction, pendingChangeCount }) });
  const previewLabel = [...DATABASE_TYPES, null].map((db) => ({ dbType: db, labelKey: ui.dataGridPreviewLabelKey(u(db)) }));
  const saveToolbarState = [];
  for (let bits = 0; bits < 16; bits++) {
    const o = { editable: !!(bits & 1), hasSaveTarget: !!(bits & 2), hasPendingChanges: !!(bits & 4), isSaving: !!(bits & 8) };
    saveToolbarState.push({ ...o, ...ui.dataGridSaveToolbarState(o) });
  }
  const deleteToolbarState = [];
  for (let bits = 0; bits < 16; bits++)
    for (const deletableTargetCount of [0, 1, 4]) {
      const o = { editable: !!(bits & 1), canDeleteRows: !!(bits & 2), canDeleteExistingRows: !!(bits & 4), isSaving: !!(bits & 8), deletableTargetCount };
      deleteToolbarState.push({ ...o, ...dataGridDeleteRowToolbarState(o) });
    }
  return { saveActionMode: { modes: saveActionMode, previewLabel }, saveToolbarState, deleteToolbarState };
}

async function placementFixture() {
  const { buildOrderedGridRows } = await importVue("lib/dataGrid/gridNewRowPlacement.ts");
  const m = (token, anchorId, position) => ({ token, placement: anchorId === undefined ? null : { anchorId, position } });
  const CASES = [
    ["no pending", [0, 1, 2], [], 0],
    ["append", [0, 1, 2], [m(1), m(2)], 2],
    ["above first", [0, 1, 2], [m(1, 0, "above")], 1],
    ["below middle twice keeps creation order", [0, 1, 2], [m(1, 1, "below"), m(2, 1, "below")], 2],
    ["above twice", [0, 1, 2], [m(1, 1, "above"), m(2, 1, "above")], 2],
    ["below a pending row", [0, 1], [m(1, 0, "below"), m(2, -1, "below")], 2],
    ["above a pending row", [0, 1], [m(1, 1, "below"), m(2, -1, "above")], 2],
    ["anchor filtered out falls to end", [2, 0], [m(1, 1, "below"), m(2, 0, "above")], 2],
    ["anchor deleted pending falls to end", [0, 1], [m(5, -9, "below")], 1],
    ["meta shorter than rows", [0], [m(1, 0, "above")], 3],
    ["sorted source order", [3, 1, 2, 0], [m(1, 2, "below"), m(2, 3, "above"), m(3)], 3],
    ["duplicate source index", [0, 0, 1], [m(1, 0, "below")], 1],
    ["empty source", [], [m(1, 0, "below"), m(2)], 2],
    ["mixed chain", [0, 1, 2], [m(1, 2, "above"), m(2, -1, "below"), m(3, -2, "below"), m(4, 0, "below")], 4],
  ];
  return CASES.map(([name, sourceIndices, newRowMeta, newRowCount]) => ({ name, sourceIndices, newRowMeta, newRowCount, order: buildOrderedGridRows(sourceIndices, newRowMeta, newRowCount) }));
}

async function clipboardFixture() {
  const c = await importVue("lib/dataGrid/dataGridClipboard.ts");
  const PARSE = ["", "a", "a\tb", "a\tb\n", "a\tb\r\nc\td\r\n", "a\rb", "a\n\nb", "\t", "a\tb\nc", "x\n", "\n", "a\t\tb", "é\t中文"];
  const clipboardParse = { external: PARSE.map((text) => ({ text, rows: c.parseDataGridClipboard(text) })), internal: [] };
  const internal = [
    ["matrix with tabs and newlines", "a b\tc", [["a\tb", "c\nd"], [null, 1]], null],
    ["header", "id\tname\n1\tx", [[1, "x"]], ["id", "name"]],
    ["json and booleans", "j", [[{ a: 1 }, true, false, 1.5]], null],
  ];
  for (const [name, text, rows, header] of internal) {
    c.rememberDataGridClipboardCopy(text, rows, header ?? undefined);
    clipboardParse.internal.push({ name, text, copiedRows: rows, header, rows: c.parseDataGridClipboard(text), otherText: c.parseDataGridClipboard(`${text}!`) });
  }
  c.clearDataGridClipboardCopy();
  clipboardParse.internal.push({ name: "cleared", text: "a b\tc", copiedRows: null, header: null, rows: c.parseDataGridClipboard("a b\tc"), otherText: null });

  const MATRICES = [
    [["x"]],
    [["a", "b"], ["c", "d"]],
    [["a", "b", "c"], ["d"], ["e", "f", "g", "h"]],
    [[null, "x"]],
    [[]],
    [],
  ];
  const pastePlan = [];
  for (const rows of MATRICES) for (const [maxRows, maxColumns] of [[1, 1], [2, 2], [5, 5], [0, 3], [3, 0], [1, 3]]) pastePlan.push({ rows, maxRows, maxColumns, cells: c.planDataGridPaste(rows, maxRows, maxColumns) });
  return { clipboardParse, pastePlan };
}

async function temporalFixture() {
  const t = await importVue("lib/dataGrid/dataGridTemporalEditor.ts");
  const TYPES = ["date", "DATE", "date32", "datetime", "datetime(3)", "datetime2(7)", "datetime64(6, 'UTC')", "smalldatetime", "datetimeoffset", "timestamp", "timestamp(6) with time zone", "timestamptz", "TIMESTAMP_LTZ", "time", "time(3)", "timetz", "time64(9)", "time with time zone", "interval", "varchar", "", "timestamp(12)", "Nullable(DateTime64(3))"];
  const config = [];
  for (const type of TYPES) for (const scale of [undefined, null, 2, 12, -1]) config.push({ dataType: type, numericScale: scale ?? null, scaleGiven: scale !== undefined, config: t.temporalCellEditorConfig(scale === undefined ? type : { data_type: type, numeric_scale: scale }) ?? null });
  const VALUES = [null, "", "  ", "2024-01-02", "2024-01-02 03:04", "2024-01-02 03:04:05", "2024-01-02T03:04:05.123456", "2024-01-02 03:04:05.123456789+08", "03:04", "03:04:05.5", "bad", 20240102, true];
  const format = [];
  const parse = [];
  for (const kind of ["date", "time", "datetime"])
    for (const value of VALUES) {
      format.push({ kind, value, text: t.formatTemporalInputValue(value, kind) });
      if (typeof value === "string") parse.push({ kind, value, parsed: t.parseTemporalInputValue(value, kind) });
    }
  const step = [];
  for (const [value, kind] of [["2024-01-31", "date"], ["2024-02-29 23:59:59.5", "datetime"], ["00:00:00", "time"], ["9999-12-31", "date"], ["0001-01-01 00:00:00", "datetime"]])
    for (const part of ["year", "month", "day", "hour", "minute", "second"]) for (const delta of [1, -1]) step.push({ value, kind, part, delta, result: t.stepTemporalInputValue(value, kind, part, delta) });
  return { config, format, parse, step };
}

async function smallRulesFixture() {
  const { resolveDataGridNewRowCellPlaceholder } = await importVue("lib/dataGrid/dataGridDefaultPlaceholder.ts");
  const b = await importVue("lib/dataGrid/dataGridBooleanColumn.ts");
  const defaultPlaceholder = [];
  const rows = [
    ["no row", undefined],
    ["new null", { data: [null], isNew: true }],
    ["new value", { data: ["x"], isNew: true }],
    ["draft null", { data: [null], isNew: false, isDraft: true }],
    ["existing null", { data: [null], isNew: false }],
  ];
  for (const [rowName, row] of rows)
    for (const def of [undefined, null, "", "  ", "NULL", "null", "0", "now()", " 'x' "]) {
      const column = def === undefined ? undefined : { column_default: def };
      defaultPlaceholder.push({ row: rowName, rowState: row ?? null, columnDefault: def ?? null, columnGiven: def !== undefined, placeholder: resolveDataGridNewRowCellPlaceholder({ row, columnIndex: 0, column, draftFallback: "(draft)" }) });
    }
  const booleanValues = {
    editorValues: b.BOOLEAN_CELL_EDITOR_VALUES,
    isBooleanColumn: ["boolean", "BOOL", " bool ", "bit", "bit(1)", "tinyint(1)", "int", "", undefined].flatMap((type) => ["mysql", "sqlserver", "postgres", undefined].map((db) => ({ dataType: type ?? null, dbType: db ?? null, boolean: b.isBooleanColumnType(type, db) }))),
    normalize: [null, true, false, 0, 1, 2, -1, "true", " TRUE ", "1", "t", "yes", "false", "0", "f", "no", "maybe", "", {}].map((value) => ({ value, normalized: b.normalizeBooleanCellValue(value), isBoolean: b.isBooleanCellValue(value), editorValue: b.booleanCellEditorValue(value) })),
    next: [true, false, null, "x"].flatMap((current) => [true, false].map((nullable) => ({ current, nullable, next: b.nextBooleanCellValue(current, nullable) }))),
    parseEditor: [null, "true", "false", "", "TRUE"].map((value) => ({ value, parsed: b.parseBooleanCellEditorValue(value) ?? "undefined" })),
  };
  return { defaultPlaceholder, booleanValues };
}

/** A fresh useDataGridEditor on `rows`, with the getRowItem the Vue spec uses. */
async function editorFor({ dbType = "postgres", columns, rows, tableColumns, primaryKeys = [], sourceColumns, readonlyColumnIndexes, rowStatusFilter = "all" }) {
  const vue = await import("vue");
  const { useDataGridEditor } = await importVue("composables/useDataGridEditor.ts");
  const result = vue.ref({ columns, rows });
  const filter = vue.ref(rowStatusFilter);
  let editor;
  const scope = vue.effectScope();
  scope.run(() => {
    editor = useDataGridEditor({
      result: vue.computed(() => result.value),
      editable: vue.computed(() => true),
      databaseType: vue.computed(() => dbType),
      connectionId: vue.computed(() => "c1"),
      database: vue.computed(() => "app"),
      tableMeta: vue.computed(() => ({ schema: "public", tableName: "t", columns: tableColumns, primaryKeys })),
      sourceColumns: vue.computed(() => sourceColumns),
      readonlyColumnIndexes: vue.computed(() => (readonlyColumnIndexes ? new Set(readonlyColumnIndexes) : undefined)),
      onExecuteSql: vue.computed(() => undefined),
      sql: vue.computed(() => undefined),
      searchText: vue.ref(""),
      whereFilterInput: vue.ref(""),
      currentWhereInput: vue.computed(() => undefined),
      orderByInput: vue.ref(""),
      rowStatusFilter: filter,
      confirmDangerousRowDeletion: vue.computed(() => false),
      pageSize: vue.ref(100),
      currentPage: vue.ref(1),
      getRowItem: (rowId) => {
        if (rowId >= 0) {
          const row = result.value.rows[rowId];
          if (!row) return undefined;
          const changes = editor.dirtyRows.value.get(rowId);
          const deleted = editor.deletedRows.value.has(rowId);
          return { id: rowId, sourceIndex: rowId, data: row.map((v, c) => (changes?.has(c) ? (changes.get(c) ?? null) : v)), isNew: false, isDeleted: deleted, isDirtyCol: row.map((_, c) => changes?.has(c) ?? false), status: deleted ? "deleted" : changes?.size ? "edited" : "clean" };
        }
        const newIndex = -rowId - 1;
        const row = editor.newRows.value[newIndex];
        if (!row) return undefined;
        return { id: rowId, newIndex, data: row, isNew: true, isDeleted: false, isDirtyCol: row.map(() => false), status: "new" };
      },
      emit: () => {},
    });
  });
  return { editor, filter, scope };
}

const CLONE_CASES = [
  ["mysql auto_increment", "mysql", [col("id", "int", { extra: "auto_increment", is_primary_key: true }), col("name"), col("created", "timestamp", { extra: "DEFAULT_GENERATED" })]],
  ["postgres serial default", "postgres", [col("id", "int4", { column_default: "nextval('t_id_seq'::regclass)" }), col("name"), col("n", "int", { column_default: "0" })]],
  ["postgres identity", "postgres", [col("id", "int8", { extra: "GENERATED BY DEFAULT AS IDENTITY" }), col("code"), col("total", "int", { extra: "GENERATED ALWAYS AS (a + b) STORED" })]],
  ["sqlserver identity", "sqlserver", [col("Id", "int", { extra: "identity" }), col("Name"), col("x")]],
  ["sqlite autoincrement", "sqlite", [col("id", "integer", { extra: "AUTOINCREMENT" }), col("name"), col("x")]],
  ["oracle rowid", "oracle", [col("__DBX_ROWID", "ROWID"), col("NAME"), col("X")]],
  ["xugu rowid lower-case", "xugu", [col("__dbx_rowid", "ROWID"), col("name"), col("x")]],
  ["neo4j element id", "neo4j", [col("__DBX_ELEMENT_ID", "String"), col("name"), col("x")]],
  ["mysql rowid name not synthetic", "mysql", [col("__DBX_ROWID"), col("name"), col("x")]],
  ["no metadata for a column", "mysql", [col("name"), col("x")], ["missing", "name", "x"]],
  ["case-insensitive metadata", "mysql", [col("ID", "int", { extra: "AUTO_INCREMENT" }), col("name"), col("x")], ["id", "name", "x"]],
  ["source columns rename", "postgres", [col("id", "int", { column_default: "nextval('s')" }), col("name"), col("x")], ["display_id", "name", "x"], ["id", "name", undefined]],
];

async function cloneClearsFixture() {
  const out = [];
  for (const [name, dbType, tableColumns, resultColumns, sourceColumns] of CLONE_CASES) {
    const columns = resultColumns ?? tableColumns.map((c) => c.name);
    const { editor, scope } = await editorFor({ dbType, columns, rows: [columns.map((_, i) => `v${i}`)], tableColumns, sourceColumns });
    editor.cloneRow(0);
    out.push({ name, dbType, tableColumns, resultColumns: columns, sourceColumns: sourceColumns?.map((c) => c ?? null) ?? null, cleared: editor.newRows.value[0].map((v) => v === null), meta: clone(editor.newRowMeta.value[0]) });
    scope.stop();
  }
  return out;
}

const T_COLUMNS = [pk("id"), col("name"), col("qty", "int"), col("big", "bigint")];
const T_ROWS = [
  [1, "a", 10, "9007199254740993"],
  [2, "b", 20, 5],
  [3, "c", null, 7],
];
/** Pending-change scenarios: ops against useDataGridEditor, then the `prepareDataGridSave` options. */
const EDIT_SCENARIOS = [
  ["edit one cell", [["apply", 0, 1, "z"]]],
  ["edit back to original clears", [["apply", 0, 1, "z"], ["apply", 0, 1, "a"]]],
  ["edit numeric coerces", [["apply", 1, 2, "21"], ["apply", 0, 3, "9007199254740995"]]],
  ["edit same value is no-op", [["apply", 1, 2, "20"]]],
  ["set null", [["apply", 2, 1, null], ["apply", 0, 2, null]]],
  ["empty over NULL stays NULL", [["apply", 2, 2, ""]]],
  ["restore cell", [["apply", 0, 1, "z"], ["apply", 0, 2, "11"], ["restoreCell", 0, 1]]],
  ["add row then edit it", [["addRow"], ["apply", -1, 1, "new"], ["apply", -1, 2, "5"]]],
  ["add rows below", [["addRows", 2, { anchorId: 0, position: "below" }]]],
  ["add rows above then end", [["addRows", 1, { anchorId: 1, position: "above" }], ["addRows", 2, null]]],
  ["add rows capped at 1000", [["addRows", 1500, null]]],
  ["delete existing stages it", [["delete", [1]]]],
  ["delete new removes it", [["addRow"], ["addRow"], ["delete", [-1]]]],
  ["delete mixed", [["addRow"], ["apply", 0, 1, "z"], ["delete", [0, -1, 2]]]],
  ["restore deleted row", [["delete", [0, 1]], ["restoreRow", 0]]],
  ["clone existing", [["clone", 1]]],
  ["clone edited row", [["apply", 1, 1, "bb"], ["clone", 1]]],
  ["clone a new row", [["addRow"], ["apply", -1, 1, "n"], ["clone", -1]]],
  ["clone rows", [["cloneRows", [0, 2]]]],
  ["undo redo", [["apply", 0, 1, "z"], ["addRow"], ["delete", [2]], ["undo"], ["undo"], ["redo"]]],
  ["undo all then edit drops redo", [["apply", 0, 1, "z"], ["undo"], ["apply", 1, 1, "y"]]],
  ["discard", [["apply", 0, 1, "z"], ["addRow"], ["delete", [1]], ["discard"]]],
  ["edit a deleted row is ignored", [["delete", [0]], ["apply", 0, 1, "z"]]],
  ["readonly column ignored", [["apply", 0, 0, "100"]], { readonlyColumnIndexes: [0] }],
  ["source column missing ignored", [["apply", 0, 1, "q"], ["apply", 0, 2, "3"]], { sourceColumns: ["id", undefined, "qty", "big"] }],
  ["status filter resets after add", [["addRow"]], { rowStatusFilter: "edited" }],
  ["status filter kept after add", [["addRow"]], { rowStatusFilter: "changed" }],
];

async function editScenarioFixture() {
  const out = [];
  identifierQuote = undefined;
  for (const [name, ops, options = {}] of EDIT_SCENARIOS) {
    const { editor, filter, scope } = await editorFor({ dbType: "postgres", columns: T_COLUMNS.map((c) => c.name), rows: clone(T_ROWS), tableColumns: T_COLUMNS, primaryKeys: ["id"], ...options });
    for (const [op, ...args] of ops) {
      if (op === "apply") editor.applyCellValue(args[0], args[1], args[2]);
      else if (op === "restoreCell") editor.restoreCellValue(args[0], args[1]);
      else if (op === "addRow") editor.addRow();
      else if (op === "addRows") editor.addRows(args[0], args[1]);
      else if (op === "delete") editor.applyDeleteRows(args[0]);
      else if (op === "restoreRow") editor.restoreRow(args[0]);
      else if (op === "clone") editor.cloneRow(args[0]);
      else if (op === "cloneRows") editor.cloneRows(args[0]);
      else if (op === "undo") editor.undoPendingChange();
      else if (op === "redo") editor.redoPendingChange();
      else if (op === "discard") editor.discardChanges();
      else throw new Error(`unknown op ${op}`);
    }
    calls.length = 0;
    api = { prepareDataGridSave: async () => ({ statements: ["--"], validationError: null }) };
    await quietly(() => editor.previewChanges());
    const prepared = calls.find((c) => c.fn === "prepareDataGridSave");
    out.push({
      name,
      ops: ops.map(([op, ...args]) => ({ op, args })),
      options: { readonlyColumnIndexes: options.readonlyColumnIndexes ?? null, sourceColumns: options.sourceColumns?.map((c) => c ?? null) ?? null, rowStatusFilter: options.rowStatusFilter ?? "all" },
      state: {
        dirtyRows: [...editor.dirtyRows.value.entries()].map(([row, changes]) => [row, [...changes.entries()]]),
        newRows: clone(editor.newRows.value.length > 20 ? editor.newRows.value.slice(0, 3) : editor.newRows.value),
        newRowCount: editor.newRows.value.length,
        newRowMeta: clone(editor.newRowMeta.value.length > 20 ? editor.newRowMeta.value.slice(0, 3) : editor.newRowMeta.value),
        deletedRows: [...editor.deletedRows.value].sort((a, b) => a - b),
        pendingChangeCount: editor.pendingChangeCount.value,
        hasPendingChanges: editor.hasPendingChanges.value,
        canUndo: editor.canUndoPendingChange.value,
        canRedo: editor.canRedoPendingChange.value,
        rowStatusFilter: filter.value,
      },
      saveOptions: prepared ? summarizeSaveOptions(prepared.args[0]) : null,
    });
    scope.stop();
  }
  return { columns: T_COLUMNS, rows: T_ROWS, primaryKeys: ["id"], dbType: "postgres", maxBatchInsertRows: (await importVue("composables/useDataGridEditor.ts")).DATA_GRID_MAX_BATCH_INSERT_ROWS, scenarios: out };
}

function summarizeSaveOptions(options) {
  const { newRows, ...rest } = options;
  return { ...rest, newRows: newRows.length > 20 ? newRows.slice(0, 3) : newRows, newRowCount: newRows.length };
}

// ---------------------------------------------------------------------------------------------
// Task 8: filters
// ---------------------------------------------------------------------------------------------
async function englishT() {
  const { createI18n } = await import("vue-i18n");
  const { default: en } = await importVue("i18n/locales/en.ts");
  const i18n = createI18n({ legacy: false, locale: "en", fallbackLocale: "en", missingWarn: false, fallbackWarn: false, messages: { en } });
  return i18n.global.t;
}

async function filterFixture(script, t) {
  const cf = await importVue("lib/dataGrid/dataGridColumnFilter.ts");
  const fb = await importVue("composables/useDataGridFilterBuilder.ts");
  const persist = await importVue("lib/dataGrid/dataGridFilterBuilderPersistence.ts");
  const sql = await importVue("lib/dataGrid/dataGridSql.ts");
  const vue = await import("vue");
  const { DATABASE_TYPES } = await importVue("types/generated/databaseTypes.ts");

  const allFilterModeOptions = evalSfcDeclaration(sfcDeclaration(script, "allFilterModeOptions", "DataGrid.vue"), "allFilterModeOptions", {}, "DataGrid.vue");
  const MODES = allFilterModeOptions.map((o) => o.value);
  const filterModes = {
    options: allFilterModeOptions.map((o) => ({ ...o, label: t(o.labelKey) })),
    perMode: MODES.map((mode) => ({ mode, needsValue: cf.filterModeNeedsValue(mode), usesList: cf.filterModeUsesList(mode), usesRange: cf.filterModeUsesRange(mode) })),
    perDatabase: [...DATABASE_TYPES, null].map((db) => ({ dbType: db, modes: MODES.filter((mode) => cf.filterModeIsSupportedForDatabase(mode, u(db))) })),
    hasCompleteValue: MODES.flatMap((mode) => [["", ""], ["x", ""], ["  ", "y"], ["a", "b"], [",", ""], ["'a', null", ""]].map(([raw, end]) => ({ mode, rawValue: raw, rawEndValue: end, complete: cf.filterModeHasCompleteValue(mode, raw, end) }))),
    parseValue: [
      ["42", "int"],
      ["42", ""],
      ["9007199254740993", ""],
      ["1.50", "decimal(10,2)"],
      ["'42'", "int"],
      ['"x"', "varchar"],
      ["true", "boolean"],
      ["FALSE", "bit", "mysql"],
      ["true", "bit", "postgres"],
      [" 7 ", ""],
      ["abc", "int"],
      ["1e3", ""],
      ["", ""],
      ["'", ""],
    ].map(([raw, type, db]) => ({ rawValue: raw, dataType: type, dbType: db ?? null, value: cf.parseFilterValue(raw, type ? { data_type: type } : undefined, db) })),
    parseValues: [
      ["1, 2, 3", "int"],
      ["a,'b,c',\"d\"\"e\"", "varchar"],
      ["null, 'null', NULL", "varchar"],
      ["x\ny\r\nz", ""],
      [" , ,", ""],
      ["'it''s', 5", ""],
      ["true,false", "bool"],
    ].map(([raw, type]) => ({ rawValue: raw, dataType: type, values: cf.parseFilterValues(raw, type ? { data_type: type } : undefined) })),
  };

  const rule = (id, conjunction, extra = {}) => ({ id, columnName: "c", mode: "equals", rawValue: "1", rawEndValue: "", conjunction, ...extra });
  const JOIN_CASES = [
    [],
    [["a", "AND"]],
    [["a", "AND"], ["b", "OR"]],
    [["a", "AND"], ["b", "OR"], ["c", "AND"]],
    [["a", "OR"], ["b", "AND"], ["c", "AND"], ["d", "OR"]],
  ];
  const buildGroupedWhere = evalSfcDeclaration(sfcDeclaration(script, "buildGroupedWhere", "DataGrid.vue"), "buildGroupedWhere", {}, "DataGrid.vue");
  const structuredJoin = JOIN_CASES.map((items) => ({ items: items.map(([condition, conjunction]) => ({ condition, conjunction })), where: fb.buildDataGridStructuredWhere(items.map(([condition, conjunction], i) => ({ rule: rule(String(i), conjunction), condition }))) }));
  const groupedWhere = JOIN_CASES.concat([[["a", "AND"], ["b", "AND"], ["c", "OR"], ["d", "OR"], ["e", "AND"]]]).map((items) => ({
    items: items.map(([condition, conjunction]) => ({ condition, conjunction })),
    where: buildGroupedWhere(
      items.map(([c]) => c),
      items.map(([, conj], i) => rule(String(i), conj)),
    ),
  }));

  // useDataGridFilterBuilder state operations.
  const builderOps = [];
  {
    let n = 0;
    const columns = vue.ref(["id", "name", "email"]);
    const scope = vue.effectScope();
    const builder = scope.run(() => fb.useDataGridFilterBuilder({ columns, createId: () => `r${++n}`, isComplete: (r) => cf.filterModeHasCompleteValue(r.mode, r.rawValue, r.rawEndValue), buildCondition: async (r) => `[${r.columnName}:${r.mode}:${r.rawValue}]` }));
    const snap = async (op) => {
      await vue.nextTick();
      builderOps.push({ op, rules: clone(builder.rules.value), activeCount: builder.activeCount.value, where: await builder.buildWhere(), appliedWhereInput: builder.appliedWhereInput.value });
    };
    builder.ensureRule();
    await snap("ensureRule");
    builder.addRule();
    await snap("addRule");
    builder.updateRule("r1", { columnName: "id", rawValue: "5" });
    await snap("updateRule r1 id=5");
    builder.updateRule("r2", { columnName: "name", mode: "between", rawValue: "a", rawEndValue: "m", conjunction: "OR" });
    await snap("updateRule r2 between");
    builder.updateRule("r2", { mode: "like" });
    await snap("updateRule r2 like clears end");
    builder.updateRule("r2", { mode: "is-null" });
    await snap("updateRule r2 is-null clears values");
    builder.addRule();
    builder.updateRule("r3", { columnName: "email", mode: "in", rawValue: "'a', 'b'" });
    await snap("add r3 in");
    builder.moveRule("r3", 0);
    await snap("moveRule r3 to 0");
    builder.moveRule("r3", 99);
    await snap("moveRule r3 to 99");
    builder.enableOnlyRule("r1");
    await snap("enableOnlyRule r1");
    builder.enableOnlyRule("nope");
    await snap("enableOnlyRule unknown");
    builder.updateRule("r2", { disabled: false });
    builder.updateRule("r3", { disabled: false });
    await builder.apply();
    await snap("apply");
    columns.value = ["id", "email"];
    await snap("columns change remaps missing column");
    builder.removeRule("r1");
    builder.removeRule("r2");
    builder.removeRule("r3");
    await snap("remove all");
    builder.reset();
    await snap("reset");
    columns.value = [];
    await snap("no columns");
    scope.stop();
  }
  const moveCases = [
    [["a", "b", "c"], "a", 2],
    [["a", "b", "c"], "c", 0],
    [["a", "b", "c"], "b", 1.7],
    [["a", "b", "c"], "b", -3],
    [["a"], "a", 0],
    [["a", "b"], "x", 0],
  ].map(([ids, id, target]) => ({ ids, ruleId: id, targetIndex: target, result: fb.moveDataGridStructuredFilterRule(ids.map((i) => rule(i, "AND")), id, target).map((r) => r.id) }));

  // Rule → buildDataGridContextFilterCondition options, through DataGrid.vue's own code.
  const contextFilterCondition = [];
  const filterColumns = [
    { name: "id", columnInfo: { name: "id", data_type: "int", is_nullable: false } },
    { name: "name", columnInfo: { name: "name", data_type: "varchar(50)", is_nullable: true } },
    { name: "active", columnInfo: { name: "active", data_type: "boolean", is_nullable: true } },
    { name: "price", columnInfo: { name: "price", data_type: "decimal(10,2)", is_nullable: true } },
    { name: "loose" },
  ];
  const RULE_SETS = [
    ["equals int", "mysql", [{ columnName: "id", mode: "equals", rawValue: "42" }]],
    ["every mode on name", "postgres", MODES.map((mode, i) => ({ columnName: "name", mode, rawValue: "a, 'b'", rawEndValue: "z", conjunction: i % 3 ? "AND" : "OR" }))],
    ["between price", "mysql", [{ columnName: "price", mode: "between", rawValue: "1.50", rawEndValue: "9.99" }]],
    ["in ints with null", "sqlserver", [{ columnName: "id", mode: "in", rawValue: "1, 2, null" }]],
    ["boolean", "postgres", [{ columnName: "active", mode: "equals", rawValue: "true" }]],
    ["no column info", "mysql", [{ columnName: "loose", mode: "greater-than", rawValue: "9007199254740993" }]],
    ["skipped rules", "mysql", [{ columnName: "", mode: "equals", rawValue: "1" }, { columnName: "id", mode: "equals", rawValue: "" }, { columnName: "id", mode: "equals", rawValue: "1", disabled: true }, { columnName: "id", mode: "is-null", rawValue: "" }]],
    ["cassandra drops in/between", "cassandra", [{ columnName: "id", mode: "in", rawValue: "1,2" }, { columnName: "id", mode: "equals", rawValue: "3", conjunction: "OR" }]],
    ["victoriametrics drops all", "victoriametrics", [{ columnName: "id", mode: "equals", rawValue: "3" }]],
    ["quoted", "mysql", [{ columnName: "name", mode: "like", rawValue: "'%x%'" }], '"'],
    ["grouping", "mysql", [{ columnName: "id", mode: "equals", rawValue: "1" }, { columnName: "id", mode: "equals", rawValue: "2", conjunction: "AND" }, { columnName: "name", mode: "like", rawValue: "q", conjunction: "OR" }, { columnName: "name", mode: "is-not-null", rawValue: "", conjunction: "AND" }]],
  ];
  const structuredSource = sfcDeclaration(script, "buildStructuredWhereFromRules", "DataGrid.vue");
  for (const [name, dbType, partialRules, quote] of RULE_SETS) {
    const rules = partialRules.map((r, i) => ({ id: `r${i}`, rawEndValue: "", conjunction: "AND", ...r }));
    calls.length = 0;
    api = { buildDataGridContextFilterCondition: async (o) => `[${o.columnName}:${o.mode}]` };
    const fn = evalSfcDeclaration(
      structuredSource,
      "buildStructuredWhereFromRules",
      {
        structuredFilterConditionCache: fb.createDataGridFilterConditionCache(),
        filterModeIsSupportedForDatabase: cf.filterModeIsSupportedForDatabase,
        filterModeHasCompleteValue: cf.filterModeHasCompleteValue,
        filterModeUsesList: cf.filterModeUsesList,
        filterModeUsesRange: cf.filterModeUsesRange,
        filterModeNeedsValue: cf.filterModeNeedsValue,
        parseFilterValue: cf.parseFilterValue,
        parseFilterValues: cf.parseFilterValues,
        filterBuilderColumns: { value: filterColumns },
        resolvedDatabaseType: { value: dbType },
        connectionStore: { connectionIdentifierQuote: () => quote },
        props: { connectionId: "c1" },
        buildDataGridContextFilterCondition: sql.buildDataGridContextFilterCondition,
        buildGroupedWhere,
      },
      "DataGrid.vue",
    );
    const where = await fn(rules);
    contextFilterCondition.push({ name, dbType, identifierQuote: quote ?? null, rules, options: calls.filter((c) => c.fn === "buildDataGridContextFilterCondition").map((c) => c.args[0]), conditionFormat: "[<columnName>:<mode>]", where });
  }

  // Column value filters (dataGridColumnFilter.ts).
  const columnValueFilter = { valueOptions: [], valuesOptions: [], append: [], remove: [], replace: [] };
  for (const [columnInfo, rawValue, dbType, quote] of [
    [{ data_type: "int" }, "5", "mysql"],
    [undefined, "x", "postgres", '"'],
    [{ data_type: "text" }, "", "sqlite"],
  ]) {
    calls.length = 0;
    api = { buildDataGridColumnValueFilterCondition: async () => "C" };
    await cf.buildColumnValueFilterCondition({ databaseType: dbType, identifierQuote: quote, columnName: "col", columnInfo, rawValue });
    columnValueFilter.valueOptions.push({ input: { databaseType: dbType, identifierQuote: quote ?? null, columnName: "col", columnInfo: columnInfo ?? null, rawValue }, options: calls[0].args[0] });
  }
  for (const [columnInfo, values] of [
    [{ data_type: "int" }, [1, 2, null]],
    [undefined, ["a", "9007199254740993", true]],
  ]) {
    calls.length = 0;
    api = { buildDataGridColumnValuesFilterCondition: async () => "C" };
    await cf.buildColumnValuesFilterCondition({ databaseType: "mysql", columnName: "col", columnInfo, values });
    columnValueFilter.valuesOptions.push({ input: { databaseType: "mysql", columnName: "col", columnInfo: columnInfo ?? null, values }, options: calls[0].args[0] });
  }
  const WHERES = [undefined, "", "a = 1", "where a = 1;", "(a = 1) AND (b = 2)", "(x) AND (a = 1)", "a = 1 AND b = 2", "(a = 1) AND (b = 2) AND (c = 3)", "((a = 1) AND (b = 2))", "(a = 1)"];
  for (const where of WHERES)
    for (const condition of [undefined, "", "a = 1", "b = 2", "x"]) {
      columnValueFilter.append.push({ where: where ?? null, condition: condition ?? null, result: cf.appendColumnValueFilterCondition(where, condition) });
      columnValueFilter.remove.push({ where: where ?? null, condition: condition ?? null, result: cf.removeColumnValueFilterCondition(where, condition) });
    }
  for (const where of WHERES) for (const [prev, next] of [["a = 1", "a = 2"], [undefined, "z = 1"], ["b = 2", undefined]]) columnValueFilter.replace.push({ where: where ?? null, previous: prev ?? null, next: next ?? null, result: cf.replaceColumnValueFilterCondition(where, prev, next) });

  // Persistence (dataGridFilterBuilderPersistence.ts) over the in-memory localStorage.
  const STORAGE_KEY = "dbx-data-grid-structured-filters";
  storage.removeItem(STORAGE_KEY);
  persist.dropDataGridStructuredFilterMemoryCache();
  const state = (scopeKey, rules, extra = {}) => ({ scopeKey, manualWhereInput: "", rules, appliedWhereInput: "", serverColumnFilters: {}, ...extra });
  const pOps = [];
  const pstep = (op, cacheKey, value) => {
    let result = null;
    if (op === "save") persist.saveDataGridStructuredFilterState(cacheKey, value);
    else if (op === "load") result = persist.loadDataGridStructuredFilterState(cacheKey, value) ?? null;
    else if (op === "clearTab") persist.clearDataGridStructuredFilterStatesForTab(cacheKey);
    else if (op === "dropMemory") persist.dropDataGridStructuredFilterMemoryCache();
    else if (op === "setStorage") storage.setItem(STORAGE_KEY, value);
    pOps.push({ op, cacheKey, value: value ?? null, result: clone(result), stored: storage.getItem(STORAGE_KEY) });
  };
  const named = [rule("r1", "AND", { columnName: "id" }), rule("r2", "OR", { columnName: "name", mode: "between", rawValue: "a", rawEndValue: "z", disabled: true })];
  pstep("save", "tab1", state("s1", named, { manualWhereInput: "x = 1", appliedWhereInput: "(id = 1)", serverColumnFilters: { 2: { condition: "c", keys: ["k"], labels: ["l"] } } }));
  pstep("load", "tab1", "s1");
  pstep("load", "tab1", "other-scope");
  pstep("save", "tab1", state("s2", [rule("r9", "AND", { columnName: "" })]));
  pstep("load", "tab1", "s1");
  pstep("save", "tab1-sub", state("s3", named));
  pstep("dropMemory", null);
  pstep("load", "tab1-sub", "s3");
  pstep("clearTab", "tab1");
  pstep("load", "tab1-sub", "s3");
  pstep("setStorage", null, JSON.stringify({ version: 1, entries: [["k", { scopeKey: "s", manualWhereInput: "", appliedWhereInput: "", rules: [{ id: "a", columnName: "c", mode: "bogus", rawValue: "", rawEndValue: "", conjunction: "AND" }, { id: "b", columnName: "c", mode: "equals", rawValue: "1", rawEndValue: "", conjunction: "AND", disabled: "yes" }], serverColumnFilters: { x: {}, 3: { condition: "c", keys: [1], labels: [] }, 4: { condition: "d", keys: ["a"], labels: ["b"] } } }], ["bad", 1]] }));
  pstep("dropMemory", null);
  pstep("load", "k", "s");
  pstep("setStorage", null, JSON.stringify({ version: 2, entries: [] }));
  pstep("dropMemory", null);
  pstep("load", "k", "s");
  storage.removeItem(STORAGE_KEY);
  persist.dropDataGridStructuredFilterMemoryCache();
  for (let i = 0; i < 130; i++) persist.saveDataGridStructuredFilterState(`lru${i}`, state(`s${i}`, []));
  const lruKeys = JSON.parse(storage.getItem(STORAGE_KEY)).entries.map(([k]) => k);
  storage.removeItem(STORAGE_KEY);
  persist.clearDataGridStructuredFilterStates();

  // DataGrid.vue cache/scope keys (DG:1155).
  const keyProps = [
    { cacheKey: "tab-1", connectionId: "c1", database: "app", schema: "public", context: "table-data", tableMeta: { schema: "public", tableName: "users", columns: [{ name: "id" }, { name: "name" }] } },
    { cacheKey: "", connectionId: "c1", database: "app", schema: undefined, context: "results", tableMeta: undefined },
    { cacheKey: undefined, connectionId: undefined, database: undefined, schema: undefined, context: undefined, tableMeta: { tableName: "t", columns: [] } },
  ];
  const fakeComputed = (fn) => ({
    get value() {
      return fn();
    },
  });
  const scopeKeys = keyProps.map((props) => ({
    props: clone(props),
    cacheKey: evalSfcDeclaration(sfcDeclaration(script, "structuredFilterCacheKey", "DataGrid.vue"), "structuredFilterCacheKey", { computed: fakeComputed, props }, "DataGrid.vue").value,
    scopeKey: evalSfcDeclaration(sfcDeclaration(script, "structuredFilterScopeKey", "DataGrid.vue"), "structuredFilterScopeKey", { computed: fakeComputed, props }, "DataGrid.vue").value,
  }));

  return {
    filterModes,
    structuredWhere: { join: structuredJoin, builderOps, move: moveCases },
    groupedWhere,
    contextFilterCondition,
    columnValueFilter: { ...columnValueFilter, distinctValuesLimit: (await importVue("composables/useDataGridColumnFilters.ts")).DATA_GRID_SERVER_COLUMN_FILTER_LIMIT },
    filterPersistence: { storageKey: STORAGE_KEY, version: 1, maxEntries: 128, ops: pOps, lruKeptFirst: lruKeys[0], lruKeptLast: lruKeys.at(-1), lruCount: lruKeys.length, scopeKeys },
  };
}

async function cellFilterMenuFixture(script, t) {
  const { createDataGridFilterSubmenu } = await importVue("lib/dataGrid/dataGridContextMenu.ts");
  const applied = [];
  const menu = evalSfcDeclaration(sfcDeclaration(script, "filterSubmenu", "DataGrid.vue"), "filterSubmenu", { createDataGridFilterSubmenu, t, Filter: "Filter", applyContextFilter: (mode) => applied.push(mode), clearContextFilter: () => applied.push("clear") }, "DataGrid.vue")();
  const items = menu.children.map((item) => {
    const before = applied.length;
    item.action?.();
    return { label: item.label, separator: !!item.separator, action: applied.length > before ? applied.at(-1) : null };
  });
  return { label: menu.label, icon: menu.icon, items, canUseWhereSearch: sfcDeclaration(script, "canUseWhereSearch", "DataGrid.vue"), canShowWhereSearch: sfcDeclaration(script, "canShowWhereSearch", "DataGrid.vue") };
}

// ---------------------------------------------------------------------------------------------
// Task 9: export menu, plan, file name
// ---------------------------------------------------------------------------------------------
async function exportMenuFixture(script, t) {
  const source = sfcDeclaration(script, "exportMenuItems", "DataGrid.vue");
  const out = [];
  for (const fullExport of [false, true])
    for (const context of ["results", "table-data"])
      for (const sql of [undefined, "select 1", "   "])
        for (const allResults of [0, 2])
          for (const multiRow of [false, true]) {
            const props = { fullExportResult: fullExport ? () => {} : undefined, context, exportSql: undefined, sql, allExportResults: allResults ? Array.from({ length: allResults }, () => ({})) : undefined };
            const items = evalSfcDeclaration(source, "exportMenuItems", { computed: (fn) => ({ value: fn() }), props, isMultiRow: { value: multiRow }, t }, "DataGrid.vue").value;
            out.push({ fullExportResult: fullExport, context, sql: sql ?? null, allExportResults: allResults, multiRow, items: items.map((i) => ({ value: i.value, label: i.label, separatorBefore: !!i.separatorBefore })) });
          }
  return out;
}

async function exportFileNameFixture() {
  const { defaultDataGridExportFileName } = await importVue("composables/useDataGridExport.ts");
  const { sanitizeExportBaseName, compactLocalTimestamp } = await importVue("lib/export/saveTextFile.ts");
  const BASES = [undefined, "", "users", "  my table  ", "a/b:c*d?", "query.sql", "QUERY.SQL", "tab\u0001name", "multi   space", "日本語", "...", "con"];
  const cases = [];
  for (const base of BASES)
    for (const [fallback, ext, options] of [["export", "csv", {}], ["export-page", "json", { page: true }], ["query-result", "xlsx", { allResults: true }], ["", "md", { page: true, allResults: true }]]) cases.push({ baseName: base ?? null, fallbackBaseName: fallback, extension: ext, page: !!options.page, allResults: !!options.allResults, fileName: defaultDataGridExportFileName(base, fallback, ext, options) });
  return { clock: "2026-11-07T08:09:10Z (TZ=UTC)", timestamp: compactLocalTimestamp(), sanitize: BASES.filter((b) => b !== undefined).map((b) => ({ value: b, sanitized: sanitizeExportBaseName(b) })), cases };
}

const EXPORT_ITEMS = ["exportCsv", "exportCurrentPageCsv", "exportJson", "exportCurrentPageJson", "exportMarkdown", "exportCurrentPageMarkdown", "exportTxt", "exportCurrentPageTxt", "exportXlsx", "exportXlsxWithSql", "exportCurrentPageXlsx", "exportSql", "exportCurrentPageSql", "exportAllResultsXlsx"];
const EXPORT_CONTEXTS = [
  ["table data", { context: "table-data", tableMeta: { schema: "public", tableName: "users", columns: USERS, primaryKeys: ["id"] }, exportFileBaseName: "users" }],
  ["table data with catalog", { context: "table-data", tableMeta: { catalog: "hive", schema: "s", tableName: "facts", columns: KEYLESS, primaryKeys: [] }, exportFileBaseName: "facts" }],
  ["query result streamed", { context: "results", hasQueryResultExportRequest: true, complete: false, exportFileBaseName: "Query 1" }],
  ["query result complete", { context: "results", hasQueryResultExportRequest: true, complete: true, exportFileBaseName: "Query 1" }],
  ["query result no request", { context: "results", hasQueryResultExportRequest: false, complete: false, exportFileBaseName: undefined }],
];

async function exportPlanFixture() {
  const vue = await import("vue");
  const { createPinia, setActivePinia } = await import("pinia");
  const { useDataGridExport } = await importVue("composables/useDataGridExport.ts");
  const { default: i18n } = await importVue("i18n/index.ts");
  const { runInSetup } = await import("./parity-harness.mjs");
  const pinia = createPinia();
  setActivePinia(pinia);
  const out = [];
  const columns = ["id", "name"];
  const rows = [
    [1, "a"],
    [2, "b"],
  ];
  const items = rows.map((data, id) => ({ id, sourceIndex: id, data, isNew: false, isDeleted: false, isDirtyCol: [false, false], status: "clean" }));
  const result = { columns, rows, affected_rows: 0, execution_time_ms: 1 };
  for (const [contextName, ctx] of EXPORT_CONTEXTS)
    for (const selection of [null, [0]])
      for (const item of EXPORT_ITEMS) {
        if (selection && !["exportCsv", "exportJson", "exportMarkdown", "exportTxt", "exportXlsx", "exportSql"].includes(item)) continue;
        connection = { id: "c1", name: "Conn", db_type: "postgres", database: "app" };
        identifierQuote = undefined;
        calls.length = 0;
        const EXPORT_RETURNS = { startTableExport: { status: "Done", rowsExported: 2, totalRows: 2 }, startQueryResultExport: { status: "Done", rowsExported: 2, totalRows: 2 }, buildExportSqlInsert: "INSERT INTO t VALUES (1);" };
        api = new Proxy({}, { get: (_, name) => (typeof name === "string" ? async () => EXPORT_RETURNS[name] : undefined) });
        sqlInsertModeChoice = { insertMode: "batch" };
        trackerCount = 0;
        uuidCounter = 0;
        const exporter = await runInSetup(
          () =>
            useDataGridExport({
              columns: vue.computed(() => columns),
              displayItems: vue.computed(() => items),
              sql: vue.computed(() => "select id, name from users"),
              tableMeta: vue.computed(() => ctx.tableMeta),
              databaseType: vue.computed(() => "postgres"),
              connectionId: vue.computed(() => "c1"),
              database: vue.computed(() => "app"),
              context: vue.computed(() => ctx.context),
              sourceColumns: vue.computed(() => undefined),
              columnTypes: vue.computed(() => ["int", "varchar"]),
              whereInput: vue.computed(() => "id > 0"),
              orderBy: vue.computed(() => "id"),
              exportBatchSize: vue.computed(() => 5000),
              hasCellSelection: vue.computed(() => false),
              selectedCells: vue.computed(() => ({ rows: [], columns: [] })),
              selectedCellMatrix: vue.computed(() => null),
              selectedRange: vue.computed(() => null),
              contextCell: vue.ref(null),
              contextSelectionIsSynthetic: vue.ref(false),
              getRowItem: (id) => items[id],
              selectedRowIds: vue.ref(new Set(selection ?? [])),
              hasRowSelection: vue.computed(() => !!selection),
              queryResultExportRequest: ctx.hasQueryResultExportRequest ? async (o) => ({ ...o, connectionId: "c1", database: "app", sql: "select id, name from users", executionId: "exec-1" }) : undefined,
              fullExportResult: ctx.context === "results" ? async () => result : undefined,
              hasCompleteLocalResult: vue.computed(() => !!ctx.complete),
              completeLocalResult: vue.computed(() => (ctx.complete ? result : undefined)),
              allExportResults: vue.computed(() => [
                { sheetName: "R1", result },
                { sheetName: "R2", result },
              ]),
              exportFileBaseName: vue.computed(() => ctx.exportFileBaseName),
              exportProgressDialog: vue.ref(false),
              exportProgressState: vue.ref({ title: "", tableName: "", format: "", rowsExported: 0, totalRows: null, status: "", errorMessage: null, filePath: null }),
              exportCancelHandler: vue.ref(null),
              exportCanMinimize: vue.ref(false),
            }),
          [pinia, i18n],
        );
        let error = null;
        await quietly(async () => {
          try {
            await exporter[item](selection ?? undefined);
          } catch (e) {
            error = String(e?.message ?? e);
          }
        });
        out.push({ context: contextName, contextOptions: { context: ctx.context, catalog: ctx.tableMeta?.catalog ?? null, hasQueryResultExportRequest: !!ctx.hasQueryResultExportRequest, completeLocalResult: !!ctx.complete, exportFileBaseName: ctx.exportFileBaseName ?? null }, item, rowIds: selection, calls: calls.map(summarizeExportCall), error });
      }
  return out;
}

/** One recorded export call; `path` is the plan's `ExportPath` for the calls that write the file. */
function summarizeExportCall({ fn, args }) {
  const path = { startTableExport: "TableFull", startQueryResultExport: "QueryResultFull" }[fn] ?? (fn.startsWith("exportQueryResult") || fn === "writeTextFile" ? "LocalRows" : null);
  if (fn === "startTableExport" || fn === "startQueryResultExport") return { fn, path, request: args[0] };
  if (fn === "save" || fn === "showSqlInsertModeDialog") return { fn, options: args[0] };
  if (fn === "toast") return { fn, message: args[0] };
  return { fn, path, args };
}

// ---------------------------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------------------------
/** Code the port copies by hand that no case above runs; `--check` fails when Vue edits it. */
function sourceHashes(script) {
  const ue = readSource("composables/useDataGridEditor.ts");
  const ua = readSource("composables/useDataGridActions.ts");
  const ucf = readSource("composables/useDataGridColumnFilters.ts");
  const pick = (text, name, label) => sha256(sfcDeclaration(text, name, label));
  return {
    "DataGrid.vue#buildGroupedWhere": pick(script, "buildGroupedWhere", "DataGrid.vue"),
    "DataGrid.vue#buildStructuredFilterCondition": pick(script, "buildStructuredFilterCondition", "DataGrid.vue"),
    "DataGrid.vue#clearAllFilters": pick(script, "clearAllFilters", "DataGrid.vue"),
    "DataGrid.vue#persistStructuredFilterState": pick(script, "persistStructuredFilterState", "DataGrid.vue"),
    "DataGrid.vue#selectExportMenuItem": pick(script, "selectExportMenuItem", "DataGrid.vue"),
    "useDataGridEditor.ts#saveStatementOptions": pick(ue, "saveStatementOptions", "useDataGridEditor.ts"),
    "useDataGridEditor.ts#shouldClearClonedColumn": pick(ue, "shouldClearClonedColumn", "useDataGridEditor.ts"),
    "useDataGridEditor.ts#saveChanges": pick(ue, "saveChanges", "useDataGridEditor.ts"),
    "useDataGridActions.ts#buildTableSql": pick(ua, "buildTableSql", "useDataGridActions.ts"),
    "useDataGridActions.ts#onSort": pick(ua, "onSort", "useDataGridActions.ts"),
    "useDataGridColumnFilters.ts#loadServerFilterValues": pick(ucf, "loadServerFilterValues", "useDataGridColumnFilters.ts"),
  };
}

import { readFileSync } from "node:fs";
const readSource = (path) => readFileSync(join(ROOT, "apps/desktop/src", path), "utf8");

export async function buildFixture() {
  const script = sfcScript("components/grid/DataGrid.vue");
  const t = await englishT();
  const caps = await capabilityFixture();
  const metaScope = await metaScopeFixture();
  const queryMeta = await queryMetaFixture();
  const open = await openPolicyFixture();
  const { store, actions } = await dataGridActions();
  const tableSelectSql = await tableSelectFixture(store, actions);
  const conditions = await conditionFixture();
  const sortedQuerySql = await sortFixture(store, actions);
  const coercion = await coercionFixture();
  const status = await statusFixture();
  const toolbar = await toolbarRulesFixture();
  const placement = await placementFixture();
  const clip = await clipboardFixture();
  const temporal = await temporalFixture();
  const small = await smallRulesFixture();
  const cloneClears = await cloneClearsFixture();
  const saveOptions = await editScenarioFixture();
  const filters = await filterFixture(script, t);
  const cellFilterMenu = await cellFilterMenuFixture(script, t);
  const exportMenu = await exportMenuFixture(script, t);
  const exportFileName = await exportFileNameFixture();
  const exportPlan = await exportPlanFixture();
  return {
    generatedBy: "scripts/gpui/edit-parity.mjs",
    ...caps,
    metaScope,
    queryMeta,
    ...open,
    tableSelectSql,
    ...conditions,
    sortedQuerySql,
    ...coercion,
    ...status,
    ...toolbar,
    placement,
    ...clip,
    temporal,
    ...small,
    cloneClears,
    saveOptions,
    ...filters,
    cellFilterMenu,
    exportMenu,
    exportPlan,
    exportFileName,
    sfcSourceHashes: sourceHashes(script),
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("edit-parity.mjs");
if (isMain) writeOrCheck(OUTPUT, await buildFixture(), "scripts/gpui/edit-parity.mjs");
