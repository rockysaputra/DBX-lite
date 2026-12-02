#!/usr/bin/env node
// Records how Vue's table structure editor logic behaves, as replayable cases for the GPUI
// structure engine (crates/dbx-gpui/src/structure/, plan
// docs/superpowers/plans/2026-11-19-gpui-p3-3-structure-engine.md, every task). Paths are
// relative to apps/desktop/src. Sections:
//
// - `capabilities`: lib/table/tableStructureCapabilities.ts `getTableStructureCapabilities` for
//   every manifest database type (and none) × connection type × PostgreSQL product version, plus
//   the per-type helpers `canEditTableStructure`, `supportsLocalTableColumnReorder` and
//   `canAddTableStructureColumn`.
// - `metadataCapabilities`: lib/table/tableMetadataCapabilities.ts per type.
// - `harvest`: every call the Vue specs listed in SPECS make into the HARVESTED modules
//   (spec-harvest.mjs). `createCopiedColumnDrafts` / `cloneColumnDraftAsNew` cases also carry the
//   ids their `createId` callback returned, in call order (`createIds`).
// - `dataTypes`: lib/table/tableStructureEditorState.ts type helpers over every static type option
//   of each `DATA_TYPE_OPTIONS` key and alias, plus the MySQL / PostgreSQL / SQLite help keys.
// - `sfc`: components/structure/TableStructureEditor.vue script-local functions, compiled from
//   their verbatim text (parity-harness `evalSfcDeclaration`) against stand-in refs: change
//   detection, refresh scope, pending changes, presets, index types, type-option merge, history
//   operation, the width normalizers and density tables; plus TSS `isSyntheticContextMenuClick`.
// - `concurrent`: lib/table/concurrentIndexAvailability.ts, lib/sql/queryTimeout.ts
//   `queryTimeoutSecsForConcurrentIndex`, lib/sql/sqlBatchScript.ts `joinSqlStatementsForScript`.
// - `helpers`: TSS exports that no spec calls, as `{fn, args, result}` cases.
// - `templates`: lib/table/tableColumnTemplates.ts `createTableColumnTemplateDrafts`.
// - `draftSamples`: `TableStructureEditorDraft` objects built by TSE `createCurrentDraft` (verbatim)
//   over drafts from the real builders, plus a legacy draft and one with unknown keys.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/structure-parity.mjs [--check]
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { ROOT, SRC, evalSfcDeclaration, importVue, sfcDeclaration, sfcScript, sha256, writeOrCheck } from "./parity-harness.mjs";
import { installPlatform, plain, prepareHarvest, runSpecs } from "./spec-harvest.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/structure-parity.json");
const SCRIPT = "scripts/gpui/structure-parity.mjs";
process.env.TZ = "UTC";
// Each harvested case records `navigator.platform`; pin it so the fixture is the same on every OS.
installPlatform("MacIntel");

const TSC = "lib/table/tableStructureCapabilities.ts";
const TMC = "lib/table/tableMetadataCapabilities.ts";
const TSS = "lib/table/tableStructureEditorState.ts";
const TSL = "lib/table/tableStructureMetadataLoading.ts";
const MH = "lib/table/mysqlDataTypeHelp.ts";
const PH = "lib/table/postgresDataTypeHelp.ts";
const SH = "lib/table/sqliteDataTypeHelp.ts";
const MTE = "lib/table/mysqlTableEngine.ts";
const MTC = "lib/table/mysqlTableCollation.ts";
const MAC = "lib/table/mysqlAutoIncrementCounter.ts";
const CP = "lib/table/constraintPresentation.ts";
const CDC = "lib/database/createDatabaseCharsetOptions.ts";
const TSE = "components/structure/TableStructureEditor.vue";

// `buildMysqlAutoIncrementCounterStatement` is async with a builder callback: Task 3 hand-ports
// its two spec cases, so it is neither recorded nor run here.
const MAC_RECORDED = ["mysqlAutoIncrementCounterDraft", "refreshMysqlAutoIncrementCounterDraft", "canEditMysqlAutoIncrementCounter"];
export const HARVESTED = { [TSC]: "all", [TMC]: "all", [TSS]: "all", [TSL]: "all", [MH]: "all", [PH]: "all", [SH]: "all", [MTE]: "all", [MTC]: "all", [MAC]: MAC_RECORDED, [CP]: "all", [CDC]: "all" };
export const SPECS = [
  "lib/__tests__/table/tableStructureCapabilities.spec.ts",
  "lib/table/__tests__/tableMetadataCapabilities.spec.ts",
  "lib/__tests__/table/tableStructureEditorState.spec.ts",
  "lib/__tests__/table/tableStructureEditorState.geometry.spec.ts",
  "lib/__tests__/table/mysqlDataTypeHelp.spec.ts",
  "lib/__tests__/table/postgresDataTypeHelp.spec.ts",
  "lib/__tests__/table/sqliteDataTypeHelp.spec.ts",
  "lib/__tests__/table/mysqlTableEngine.spec.ts",
  "lib/__tests__/table/mysqlTableCollation.spec.ts",
  "lib/__tests__/table/mysqlAutoIncrementCounter.spec.ts",
  "lib/__tests__/table/tableStructureMetadataLoading.spec.ts",
  "lib/__tests__/database/createDatabaseCharsetOptions.spec.ts",
  "lib/table/__tests__/constraintPresentation.spec.ts",
];
// The two async `buildMysqlAutoIncrementCounterStatement` cases (mysqlAutoIncrementCounter.spec.ts:60-94)
// need `vi.fn` and `.resolves`; they call only the excluded function, so they are not run.
const SKIPPED_TESTS = ["emits no DDL when unchanged and delegates changed values to the existing builder", "does not emit when metadata is unavailable and preserves builder validation errors"];

const harvest = prepareHarvest(HARVESTED);
await harvest.loadReal();

// `createId` results of the copy / clone builders, in call order (matched to the recorded cases
// after the run). Only top-level calls are recorded; nested calls through the recorders are not.
const CREATE_ID_FNS = { createCopiedColumnDrafts: 2, cloneColumnDraftAsNew: 1 };
const createIdLog = [];
{
  const record = globalThis.__harvestRecord;
  let depth = 0;
  let inSpecs = false;
  globalThis.__structureParityInSpecs = (value) => {
    inSpecs = value;
  };
  globalThis.__harvestRecord = (path, name, args) => {
    const slot = path === TSS ? CREATE_ID_FNS[name] : undefined;
    let ids;
    if (slot !== undefined && depth === 0 && inSpecs && typeof args[slot] === "function") {
      const createId = args[slot];
      ids = [];
      args = [...args];
      args[slot] = (...a) => {
        const id = createId(...a);
        ids.push(id);
        return id;
      };
    }
    depth++;
    try {
      return record(path, name, args);
    } finally {
      depth--;
      if (ids) createIdLog.push({ fn: name, ids });
    }
  };
}

const tsc = await importVue(TSC);
const tmc = await importVue(TMC);
const tss = await importVue(TSS);
const mh = await importVue(MH);
const ph = await importVue(PH);
const sh = await importVue(SH);
const cia = await importVue("lib/table/concurrentIndexAvailability.ts");
const qt = await importVue("lib/sql/queryTimeout.ts");
const batch = await importVue("lib/sql/sqlBatchScript.ts");
const tct = await importVue("lib/table/tableColumnTemplates.ts");
const manifest = await importVue("lib/database/databaseDriverManifest.ts");
const jdbc = await importVue("lib/database/jdbcDialect.ts");
const userAdmin = await importVue("lib/database/databaseUserAdmin.ts");

const TYPES = manifest.manifestDatabaseTypes();
const TABS = ["columns", "indexes", "foreignKeys", "constraints", "triggers", "ddl"];
const clone = (value) => JSON.parse(JSON.stringify(value));

// ---------------------------------------------------------------------------------------------
// Capabilities
// ---------------------------------------------------------------------------------------------
const PG_VERSIONS = [undefined, "", "PostgreSQL 10.4 on x86_64-pc-linux-gnu", "10.23", "9.6.3", "PostgreSQL 11.0", "16.2", "EnterpriseDB 10"];

function capabilitiesFixture() {
  const cases = [];
  const seen = new Set();
  const add = (databaseType, connectionDatabaseType, productVersion) => {
    const key = JSON.stringify([databaseType ?? null, connectionDatabaseType ?? null, productVersion ?? null]);
    if (seen.has(key)) return;
    seen.add(key);
    cases.push({ databaseType: databaseType ?? null, connectionDatabaseType: connectionDatabaseType ?? null, productVersion: productVersion ?? null, caps: plain(tsc.getTableStructureCapabilities(databaseType, connectionDatabaseType, productVersion)) });
  };
  for (const t of [undefined, ...TYPES]) {
    add(t, undefined, undefined);
    add(t, t, undefined);
  }
  for (const c of ["sqlite", "rqlite", "turso"]) add("sqlite", c, undefined);
  for (const v of PG_VERSIONS) {
    add("postgres", "postgres", v);
    add("postgres", undefined, v);
    add("gaussdb", "gaussdb", v);
  }
  const helpers = [undefined, ...TYPES].map((t) => ({
    databaseType: t ?? null,
    canEditTableStructure: tsc.canEditTableStructure(t),
    supportsLocalTableColumnReorder: tsc.supportsLocalTableColumnReorder(t, t),
    canAddTableStructureColumnCreate: tsc.canAddTableStructureColumn(t, true),
    canAddTableStructureColumnEdit: tsc.canAddTableStructureColumn(t, false),
  }));
  return { cases, helpers };
}

function metadataCapabilitiesFixture() {
  return [undefined, ...TYPES].map((t) => {
    const caps = tmc.getTableMetadataCapabilities(t);
    return {
      databaseType: t ?? null,
      caps: plain(caps),
      firstTab: { create: tmc.firstStructureMetadataTab(caps, true), edit: tmc.firstStructureMetadataTab(caps, false) },
      supported: Object.fromEntries(TABS.map((tab) => [tab, { create: tmc.isStructureMetadataTabSupported(tab, caps, true), edit: tmc.isStructureMetadataTabSupported(tab, caps, false) }])),
    };
  });
}

// ---------------------------------------------------------------------------------------------
// Data types
// ---------------------------------------------------------------------------------------------
const TSS_TEXT = readFileSync(join(SRC, TSS), "utf8");
const DATA_TYPE_OPTION_ALIASES = evalSfcDeclaration(sfcDeclaration(TSS_TEXT, "DATA_TYPE_OPTION_ALIASES", TSS), "DATA_TYPE_OPTION_ALIASES", {}, TSS);

function typeCase(t, raw) {
  const { baseType } = tss.splitDataType(raw);
  return {
    raw,
    split: plain(tss.splitDataType(raw)),
    baseInput: tss.dataTypeBaseInputValue(t, raw),
    lengthInput: tss.dataTypeLengthInputValue(t, raw),
    lengthDisabled: tss.isDataTypeLengthDisabled(t, baseType),
    defaultLength: tss.getDefaultLengthForType(t, baseType),
    defaultLengthMysql8Safe: tss.getDefaultLengthForType(t, baseType, { omitMysqlDeprecatedDefaults: true }),
    lengthUnitOptions: [...tss.getDataTypeLengthUnitOptions(t, raw)],
    lengthUnit: tss.dataTypeLengthUnitValue(t, raw),
  };
}

function dataTypesFixture() {
  const keys = Object.keys(tss.DATA_TYPE_OPTIONS);
  const aliases = Object.keys(DATA_TYPE_OPTION_ALIASES);
  const perType = [];
  const helpOptions = new Set();
  for (const t of [...keys, ...aliases.filter((a) => !keys.includes(a))]) {
    const options = tss.getDataTypeOptions(t);
    const raws = [];
    for (const option of options) {
      helpOptions.add(option);
      raws.push(option);
      // The option at its default length, and the Oracle / Dameng length-unit spellings.
      const { baseType } = tss.splitDataType(option);
      const length = tss.getDefaultLengthForType(t, baseType);
      if (length) raws.push(tss.combineDataTypeForDatabase(t, baseType, length));
      if (tss.getDataTypeLengthUnitOptions(t, option).length) raws.push(`${option}(64 CHAR)`, `${option}(32 byte)`);
    }
    const cases = [...new Set(raws)].map((raw) => typeCase(t, raw));
    perType.push({
      databaseType: t,
      aliasOf: DATA_TYPE_OPTION_ALIASES[t] ?? null,
      options: [...options],
      controls: plain(tss.getColumnEditorControls(t)),
      defaultNewColumnDataType: tss.defaultNewColumnDataType(t),
      cases,
    });
  }
  const help = [...helpOptions].map((option) => ({
    option,
    mysql: plain(mh.getMysqlDataTypeHelp(option)),
    mysqlProductMysql: plain(mh.getMysqlDataTypeHelp(option, { product: "mysql" })),
    mysqlProductMariadb: plain(mh.getMysqlDataTypeHelp(option, { product: "mariadb" })),
    postgres: plain(ph.getPostgresDataTypeHelp(option)),
    sqlite: plain(sh.getSqliteDataTypeHelp(option)),
  }));
  return { keys, aliases: { ...DATA_TYPE_OPTION_ALIASES }, perType, help };
}

// ---------------------------------------------------------------------------------------------
// Sample metadata (shared by sfc, helpers and draftSamples)
// ---------------------------------------------------------------------------------------------
const META = {
  mysql: {
    columns: [
      { name: "id", data_type: "int", is_nullable: false, column_default: null, is_primary_key: true, extra: "auto_increment", comment: "", numeric_precision: 10, numeric_scale: 0 },
      { name: "email", data_type: "varchar(255)", is_nullable: false, column_default: null, is_primary_key: false, extra: null, comment: "login", character_set: "utf8mb4", collation: "utf8mb4_general_ci", character_maximum_length: 255 },
      { name: "status", data_type: "enum('active','disabled')", enum_values: ["active", "disabled"], is_nullable: true, column_default: "active", is_primary_key: false, extra: null, comment: null },
      { name: "user_id", data_type: "bigint", is_nullable: true, column_default: null, is_primary_key: false, extra: null },
      { name: "updated_at", data_type: "timestamp", is_nullable: true, column_default: "CURRENT_TIMESTAMP", is_primary_key: false, extra: "DEFAULT_GENERATED on update CURRENT_TIMESTAMP" },
    ],
    indexes: [
      { name: "PRIMARY", columns: ["id"], is_unique: true, is_primary: true, index_type: "BTREE" },
      { name: "idx_email", columns: ["email"], is_unique: true, is_primary: false, index_type: "BTREE", comment: "" },
      { name: "idx_status_user", columns: ["status", "user_id"], is_unique: false, is_primary: false, index_type: "BTREE" },
    ],
    foreignKeys: [{ name: "fk_user", column: "user_id", ref_schema: null, ref_table: "users", ref_column: "id", on_update: "CASCADE", on_delete: "SET NULL" }],
    triggers: [{ name: "trg_bi", event: "INSERT", timing: "BEFORE", statement: "SET NEW.updated_at = NOW()" }],
  },
  postgres: {
    columns: [
      { name: "id", data_type: "integer", is_nullable: false, column_default: "nextval('accounts_id_seq'::regclass)", is_primary_key: true, extra: null, comment: null, numeric_precision: 32, numeric_scale: 0 },
      { name: "name", data_type: "text", is_nullable: false, column_default: null, is_primary_key: false, extra: null, comment: "display name" },
      { name: "owner_id", data_type: "integer", is_nullable: true, column_default: null, is_primary_key: false, extra: null },
      { name: "created_at", data_type: "timestamp with time zone", is_nullable: false, column_default: "now()", is_primary_key: false, extra: null },
    ],
    indexes: [
      { name: "accounts_pkey", columns: ["id"], is_unique: true, is_primary: true, index_type: "btree", included_columns: [], filter: null },
      { name: "idx_accounts_name", columns: ["name"], is_unique: false, is_primary: false, index_type: "btree", included_columns: ["created_at"], filter: "name <> ''", comment: "lookup" },
    ],
    foreignKeys: [{ name: "fk_owner", column: "owner_id", ref_schema: "public", ref_table: "users", ref_column: "id", on_update: "NO ACTION", on_delete: "CASCADE" }],
    triggers: [{ name: "trg_touch", event: "UPDATE", timing: "BEFORE", statement: "EXECUTE FUNCTION touch()" }],
  },
  clickhouse: {
    columns: [
      { name: "id", data_type: "UInt64", is_nullable: false, column_default: null, is_primary_key: true, extra: null },
      { name: "name", data_type: "Nullable(String)", is_nullable: true, column_default: null, is_primary_key: false, extra: null, comment: "" },
      { name: "ts", data_type: "DateTime", is_nullable: false, column_default: "now()", is_primary_key: false, extra: null },
    ],
    indexes: [],
    foreignKeys: [],
    triggers: [],
  },
  sqlserver: {
    columns: [
      { name: "id", data_type: "int", is_nullable: false, column_default: null, is_primary_key: true, extra: "identity(1,1)" },
      { name: "title", data_type: "nvarchar(100)", is_nullable: true, column_default: "(N'')", is_primary_key: false, extra: null, comment: "Title" },
    ],
    indexes: [{ name: "PK_items", columns: ["id"], is_unique: true, is_primary: true, index_type: "CLUSTERED" }],
    foreignKeys: [],
    triggers: [],
  },
};

const CONNECTIONS = {
  mysql: { db_type: "mysql", driver_profile: "mysql" },
  postgres: { db_type: "postgres" },
  clickhouse: { db_type: "clickhouse" },
  sqlserver: { db_type: "sqlserver" },
};

// ---------------------------------------------------------------------------------------------
// TableStructureEditor.vue script-local functions
// ---------------------------------------------------------------------------------------------
const TSE_SCRIPT = sfcScript(TSE);
const tseDecl = (name) => sfcDeclaration(TSE_SCRIPT, name, TSE);
const TSE_FUNCTIONS = [
  "sameList",
  "sameText",
  "columnChanged",
  "indexChanged",
  "foreignKeyChanged",
  "triggerChanged",
  "captureStructureRefreshScope",
  "hasPendingStructureChanges",
  "indexTypesByDb",
  "indexTypeOptions",
  "defaultValuePresets",
  "mergeDataTypeOptions",
  "primarySqlOperation",
  "structureDensityValues",
  "structureDensityMetrics",
  "metricsForDensity",
  "isStructureEditorDensity",
  "normalizeStructureColumnWidths",
  "normalizeStructureIndexColumnWidths",
  "STRUCTURE_COLUMN_WIDTH_COUNT",
  "STRUCTURE_INDEX_COLUMN_WIDTH_COUNT",
  "PERSISTED_STRUCTURE_INDEX_COLUMN_WIDTHS",
  "concurrentIndexAvailabilityState",
  "cloneDraftValue",
  "createCurrentDraft",
];
const ref = (value) => ({ value });
const computed = (fn) => ({
  get value() {
    return fn();
  },
});

/** A scope with every free name the compiled TSE functions read, over `state`. */
function tseScope(state) {
  const scope = {
    computed,
    isPhysicalTableColumnOrderChange: tsc.isPhysicalTableColumnOrderChange,
    parseExtraToColumnExtra: tss.parseExtraToColumnExtra,
    sameStructureIndexType: tss.sameStructureIndexType,
    getConcurrentIndexAvailability: cia.getConcurrentIndexAvailability,
    JSON,
    Number,
    Math,
    Array,
    Set,
  };
  const connection = ref(state.connection);
  const databaseType = ref(jdbc.tableStructureDatabaseTypeForConnection(state.connection));
  const isCreateMode = ref(!!state.createMode);
  const structureCapabilities = ref(tsc.getTableStructureCapabilities(databaseType.value, state.connection?.db_type, state.productVersion));
  Object.assign(scope, {
    connection,
    databaseType,
    isCreateMode,
    structureCapabilities,
    structureDialect: computed(() => structureCapabilities.value.dialect),
    showExtendedProperties: computed(() => tss.supportsTableStructureExtendedProperties(databaseType.value)),
    supportsTableOwner: computed(() => !isCreateMode.value && databaseType.value === "postgres"),
    canBuildMysqlAutoIncrement: ref(!!state.canBuildMysqlAutoIncrement),
    columns: ref(state.columns ?? []),
    indexes: ref(state.indexes ?? []),
    foreignKeys: ref(state.foreignKeys ?? []),
    constraints: ref(state.constraints ?? []),
    triggers: ref(state.triggers ?? []),
    constraintsLoaded: ref(!!state.constraintsLoaded),
    triggersLoaded: ref(state.triggersLoaded ?? true),
    tableComment: ref(state.tableComment ?? ""),
    originalTableComment: ref(state.originalTableComment ?? ""),
    newTableName: ref(state.newTableName ?? ""),
    mysqlTableEngine: ref(state.mysqlTableEngine ?? ""),
    originalMysqlTableEngine: ref(state.originalMysqlTableEngine ?? ""),
    mysqlAutoIncrementValue: ref(state.mysqlAutoIncrementValue),
    originalMysqlAutoIncrementValue: ref(state.originalMysqlAutoIncrementValue),
    tableOwner: ref(state.tableOwner ?? ""),
    originalTableOwner: ref(state.originalTableOwner ?? ""),
    isPartitionedParent: ref(!!state.isPartitionedParent),
    partitionStatusKnown: ref(state.partitionStatusKnown ?? true),
    ddlDirty: ref(!!state.ddlDirty),
    ddlDraft: ref(state.ddlDraft ?? null),
    ddlContent: ref(state.ddlContent ?? ""),
    activeTab: ref(state.activeTab ?? "columns"),
    loadedMetadataFacets: new Set(state.loadedMetadataFacets ?? []),
    structureScrollPositions: ref(state.scrollPositions ?? {}),
    lastAppliedInitialTabRequestId: state.appliedInitialTabRequestId,
  });
  for (const name of TSE_FUNCTIONS) scope[name] = evalSfcDeclaration(tseDecl(name), name, scope, TSE);
  return scope;
}

/** Base edit-mode state for one dialect, drafts built with the real builders. */
function baseState(dialect) {
  const meta = META[dialect];
  const databaseType = jdbc.tableStructureDatabaseTypeForConnection(CONNECTIONS[dialect]);
  return {
    connection: CONNECTIONS[dialect],
    columns: tss.createColumnDrafts(clone(meta.columns), databaseType),
    indexes: tss.createIndexDrafts(clone(meta.indexes)),
    foreignKeys: tss.createForeignKeyDrafts(clone(meta.foreignKeys)),
    triggers: tss.createTriggerDrafts(clone(meta.triggers)),
    constraintsLoaded: false,
    tableComment: "orders",
    originalTableComment: "orders",
    mysqlTableEngine: dialect === "mysql" ? "InnoDB" : "",
    originalMysqlTableEngine: dialect === "mysql" ? "InnoDB" : "",
    tableOwner: dialect === "postgres" ? "alice" : "",
    originalTableOwner: dialect === "postgres" ? "alice" : "",
  };
}

const newColumn = (name, dataType) => ({ id: `new:${name}`, name, dataType, isNullable: true, defaultValue: "", comment: "", isPrimaryKey: false, extra: {}, markedForDrop: false });
const newIndex = (name, columns, extra = {}) => ({ id: `new:${name}`, name, columns, isUnique: false, isPrimary: false, filter: "", indexType: "", includedColumns: [], comment: "", markedForDrop: false, ...extra });

const COMMON_EDITS = [
  ["unchanged", () => {}],
  ["rename column", (s) => (s.columns[1].name = "email_address")],
  ["change type", (s) => (s.columns[1].dataType = s.columns[1].dataType + "_x")],
  ["set default", (s) => (s.columns[1].defaultValue = "'x'")],
  ["clear default on null original", (s) => (s.columns[1].defaultValue = "")],
  ["change comment", (s) => (s.columns[1].comment = "changed")],
  ["comment whitespace kept", (s) => (s.columns[1].comment = (s.columns[1].comment ?? "") + " ")],
  ["toggle nullable", (s) => (s.columns[1].isNullable = !s.columns[1].isNullable)],
  ["toggle primary key", (s) => (s.columns[1].isPrimaryKey = true)],
  ["drop column", (s) => (s.columns[1].markedForDrop = true)],
  ["reorder columns", (s) => s.columns.splice(1, 2, s.columns[2], s.columns[1])],
  ["add column", (s) => s.columns.push(newColumn("added", "int"))],
  ["toggle extra auto increment", (s) => (s.columns[0].extra = { ...s.columns[0].extra, autoIncrement: !s.columns[0].extra.autoIncrement })],
  ["table comment", (s) => (s.tableComment = "orders v2")],
  ["constraints loaded", (s) => (s.constraintsLoaded = true)],
];
const INDEX_EDITS = [
  ["rename index", (s) => (s.indexes[1].name = s.indexes[1].name + "_2")],
  ["index columns", (s) => (s.indexes[1].columns = [...s.indexes[1].columns, "id"])],
  ["index unique", (s) => (s.indexes[1].isUnique = !s.indexes[1].isUnique)],
  ["index type case only", (s) => (s.indexes[1].indexType = s.indexes[1].indexType.toLowerCase())],
  ["index type change", (s) => (s.indexes[1].indexType = "HASH")],
  ["index filter", (s) => (s.indexes[1].filter = "id > 0")],
  ["index include", (s) => (s.indexes[1].includedColumns = ["id"])],
  ["index comment", (s) => (s.indexes[1].comment = "c")],
  ["index concurrently flag", (s) => (s.indexes[1].concurrently = true)],
  ["index concurrently false", (s) => (s.indexes[1].concurrently = false)],
  ["drop index", (s) => (s.indexes[1].markedForDrop = true)],
  ["new index", (s) => s.indexes.push(newIndex("idx_new", ["id"]))],
  ["fk on delete", (s) => (s.foreignKeys[0].onDelete = "RESTRICT")],
  ["fk ref schema empty vs null", (s) => (s.foreignKeys[0].refSchema = "")],
  ["fk ref table", (s) => (s.foreignKeys[0].refTable = "people")],
  ["drop fk", (s) => (s.foreignKeys[0].markedForDrop = true)],
  ["trigger statement", (s) => (s.triggers[0].statement = s.triggers[0].statement + ";")],
  ["trigger timing", (s) => (s.triggers[0].timing = "AFTER")],
  ["drop trigger", (s) => (s.triggers[0].markedForDrop = true)],
];
const DIALECT_EDITS = {
  mysql: [
    ["charset", (s) => (s.columns[1].characterSet = "latin1")],
    ["collation", (s) => (s.columns[1].collation = "utf8mb4_bin")],
    ["charset empty vs null", (s) => (s.columns[3].characterSet = "")],
    ["toggle on update", (s) => (s.columns[4].extra = { ...s.columns[4].extra, onUpdateCurrentTimestamp: false })],
    ["engine case only", (s) => (s.mysqlTableEngine = "innodb")],
    ["engine change", (s) => (s.mysqlTableEngine = "MyISAM")],
    ["auto increment changed, buildable", (s) => Object.assign(s, { canBuildMysqlAutoIncrement: true, originalMysqlAutoIncrementValue: "10", mysqlAutoIncrementValue: "20" })],
    ["auto increment changed, not buildable", (s) => Object.assign(s, { canBuildMysqlAutoIncrement: false, originalMysqlAutoIncrementValue: "10", mysqlAutoIncrementValue: "20" })],
    ["auto increment unchanged", (s) => Object.assign(s, { canBuildMysqlAutoIncrement: true, originalMysqlAutoIncrementValue: "10", mysqlAutoIncrementValue: "10" })],
    ...INDEX_EDITS,
  ],
  postgres: [
    ["owner whitespace", (s) => (s.tableOwner = " alice ")],
    ["owner change", (s) => (s.tableOwner = "bob")],
    ["identity extra", (s) => (s.columns[0].extra = { ...s.columns[0].extra, identity: { generation: "ALWAYS" } })],
    ...INDEX_EDITS,
  ],
  clickhouse: [["engine field ignored", (s) => (s.mysqlTableEngine = "MergeTree")]],
};

function createModeStates() {
  const conn = CONNECTIONS.mysql;
  const empty = { connection: conn, createMode: true, columns: [], indexes: [], foreignKeys: [], triggers: [], mysqlTableEngine: "", originalMysqlTableEngine: "" };
  return [
    ["create empty", empty],
    ["create name whitespace", { ...empty, newTableName: "   " }],
    ["create name", { ...empty, newTableName: "orders" }],
    ["create comment", { ...empty, tableComment: "c" }],
    ["create engine", { ...empty, mysqlTableEngine: "InnoDB" }],
    ["create column", { ...empty, columns: [newColumn("id", "int")] }],
    ["create index", { ...empty, indexes: [newIndex("idx", ["id"])] }],
    ["create postgres owner ignored", { ...empty, connection: CONNECTIONS.postgres, tableOwner: "bob" }],
  ];
}

function changeDetectionCases() {
  const cases = [];
  const run = (dialect, name, state) => {
    const scope = tseScope(state);
    cases.push({
      dialect,
      name,
      databaseType: scope.databaseType.value ?? null,
      createMode: scope.isCreateMode.value,
      showExtendedProperties: scope.showExtendedProperties.value,
      supportsTableOwner: scope.supportsTableOwner.value,
      state: plain(state),
      columnChanged: scope.columns.value.map((c, i) => scope.columnChanged(c, i)),
      indexChanged: scope.indexes.value.map((x) => scope.indexChanged(x)),
      foreignKeyChanged: scope.foreignKeys.value.map((x) => scope.foreignKeyChanged(x)),
      triggerChanged: scope.triggers.value.map((x) => scope.triggerChanged(x)),
      scope: plain(scope.captureStructureRefreshScope()),
      pending: scope.hasPendingStructureChanges(),
    });
  };
  for (const dialect of ["mysql", "postgres", "clickhouse"]) {
    for (const [name, edit] of [...COMMON_EDITS, ...(DIALECT_EDITS[dialect] ?? [])]) {
      const state = baseState(dialect);
      edit(state);
      run(dialect, name, state);
    }
  }
  for (const [name, state] of createModeStates()) run("create", name, state);
  return cases;
}

function sfcFixture() {
  const probe = tseScope({ connection: CONNECTIONS.mysql });
  const lists = [null, [], ["a"], ["a", "b"], ["b", "a"], ["a", "b", "c"]];
  const texts = [null, "", " ", "a", "A"];
  const sameList = [];
  for (const left of lists) for (const right of lists) sameList.push({ left, right, result: probe.sameList(left ?? undefined, right ?? undefined) });
  sameList.push({ left: null, right: [], result: probe.sameList(null, []) });
  const sameText = [];
  for (const left of texts) for (const right of texts) sameText.push({ left, right, result: probe.sameText(left, right) });

  const connections = [
    ...[undefined, ...TYPES].map((t) => (t ? { db_type: t } : undefined)),
    { db_type: "gaussdb", driver_profile: "gaussdb-m" },
    { db_type: "gaussdb", driver_profile: "GaussDB-M" },
    { db_type: "mysql", driver_profile: "gaussdb-m" },
    { db_type: "gbase", driver_profile: "gbase8s" },
    { db_type: "jdbc", connection_string: "jdbc:postgresql://h/db" },
  ];
  const perConnection = connections.map((connection) => {
    const scope = tseScope({ connection });
    return {
      connection: connection ?? null,
      databaseType: scope.databaseType.value ?? null,
      dialect: scope.structureDialect.value,
      indexType: scope.structureCapabilities.value.indexType,
      indexTypeOptions: [...scope.indexTypeOptions.value],
      defaultValuePresets: plain(scope.defaultValuePresets.value),
    };
  });

  const mergeDataTypeOptions = [
    [[], []],
    [["int", "TEXT"], ["INT", "varchar"]],
    [[" int ", "", "  "], ["Int", "bigint"]],
    [["citext", "CITEXT", "Citext"], []],
    [[], ["VARCHAR", "varchar", "text"]],
    [["a"], ["b", "A", " b "]],
  ].map(([primary, fallback]) => ({ primary, fallback, result: probe.mergeDataTypeOptions(primary, fallback) }));

  const primarySqlOperation = [
    "ALTER TABLE t ADD COLUMN x int;",
    "  create index i on t(x); drop index j;",
    ";;  drop table t",
    "",
    ";",
    "   ",
    "-- comment\nALTER TABLE t",
    "123 abc",
    "comment on column t.x is 'a;b'",
    "EXEC sp_rename 't.a', 'b'",
    'UPDATE "t" SET a = 1',
  ].map((sql) => ({ sql, result: probe.primarySqlOperation(sql) }));

  const densities = probe.structureDensityValues;
  const widthInputs = [
    ["valid standard", [32, 200, 160, 104, 72, 64, 128, 260, 90, 140, 160, 136]],
    ["below min", [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]],
    ["legacy 11 wide", [32, 200, 160, 104, 72, 64, 128, 260, 90, 160, 136]],
    ["legacy 11 wide below min", [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]],
    ["string numbers", ["32", "200", "160", "104", "72", "64", "128", "260", "90", "140", "160", "136"]],
    ["wrong length 10", [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]],
    ["wrong length 13", [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13]],
    ["NaN entry", [32, "x", 160, 104, 72, 64, 128, 260, 90, 140, 160, 136]],
    ["null entry", [32, null, 160, 104, 72, 64, 128, 260, 90, 140, 160, 136]],
    ["not an array", { 0: 1 }],
    ["string", "[1,2]"],
    ["null", null],
    ["empty", []],
    ["index valid", [148, 224, 72, 108, 148, 180, 148, 100, 84]],
    ["index below min", [1, 2, 3, 4, 5, 6, 7, 8, 9]],
    ["index wrong length", [148, 224, 72, 108, 148, 180, 148, 100]],
    ["index NaN", [148, 224, 72, "nope", 148, 180, 148, 100, 84]],
    ["index fractional", [148.5, 224.25, 72, 108, 148, 180, 148, 100, 84]],
  ];
  const widths = [];
  for (const density of densities) {
    for (const [name, value] of widthInputs) {
      widths.push({ name, density, value, columns: plain(probe.normalizeStructureColumnWidths(value, density)), indexes: plain(probe.normalizeStructureIndexColumnWidths(value, density)) });
    }
  }

  const syntheticContextMenuClick = [];
  for (const contextMenuButton of [null, 0, 1, 2]) for (const ctrl of [false, true]) for (const clickButton of [0, 1, 2]) syntheticContextMenuClick.push({ contextMenuButton, ctrl, clickButton, result: tss.isSyntheticContextMenuClick(contextMenuButton, ctrl, clickButton) });

  return {
    sourceHashes: Object.fromEntries(TSE_FUNCTIONS.map((n) => [`TableStructureEditor.vue#${n}`, sha256(tseDecl(n))])),
    sameList,
    sameText,
    changeDetection: changeDetectionCases(),
    perConnection,
    indexTypesByDb: clone(probe.indexTypesByDb),
    mergeDataTypeOptions,
    primarySqlOperation,
    postgresListRolesSql: userAdmin.postgresListRolesSql(),
    densities: [...densities],
    structureDensityMetrics: clone(probe.structureDensityMetrics),
    columnWidthCount: probe.STRUCTURE_COLUMN_WIDTH_COUNT,
    indexColumnWidthCount: probe.STRUCTURE_INDEX_COLUMN_WIDTH_COUNT,
    persistedIndexColumnWidths: [...probe.PERSISTED_STRUCTURE_INDEX_COLUMN_WIDTHS],
    widths,
    isSyntheticContextMenuClick: syntheticContextMenuClick,
  };
}

// ---------------------------------------------------------------------------------------------
// Concurrent indexes
// ---------------------------------------------------------------------------------------------
const AVAILABILITY_KEYS = ["hasOriginal", "isPrimary", "markedForDrop", "isPartitionedParent", "partitionStatusKnown", "supportsIndexConcurrent", "supportsCreateIndex"];

function concurrentFixture() {
  const availability = [];
  for (let bits = 0; bits < 1 << AVAILABILITY_KEYS.length; bits++) {
    const input = Object.fromEntries(AVAILABILITY_KEYS.map((k, i) => [k, !!(bits & (1 << i))]));
    availability.push({ input, result: plain(cia.getConcurrentIndexAvailability(input)) });
  }
  const statements = [
    'CREATE INDEX CONCURRENTLY "idx_a" ON "public"."t" ("a");',
    'CREATE UNIQUE INDEX CONCURRENTLY "idx_b" ON t (b);',
    "create index concurrently idx_c on t (c);",
    'CREATE INDEX CONCURRENTLY IF NOT EXISTS "idx_d" ON t (d);',
    'CREATE INDEX CONCURRENTLY "public"."idx_e" ON t (e);',
    "CREATE INDEX CONCURRENTLY public . idx_f ON t (f);",
    'CREATE INDEX CONCURRENTLY "My Index" ON t (g);',
    "CREATE INDEX idx_plain ON t (h);",
    "CREATE UNIQUE INDEX idx_plain_unique ON t (i);",
    "DROP INDEX CONCURRENTLY idx_old;",
    "CREATE INDEX CONCURRENTLY ON t (nameless);",
    "CREATE  UNIQUE   INDEX   CONCURRENTLY   idx_spaces$1 ON t (j);",
    "ALTER TABLE t ADD COLUMN x int;",
  ];
  const names = [...statements.map((s) => ({ statements: [s], result: cia.concurrentIndexNamesInStatements([s]) })), { statements, result: cia.concurrentIndexNamesInStatements(statements) }, { statements: [], result: [] }];

  const pgIndexes = tss.createIndexDrafts(clone(META.postgres.indexes));
  const lists = [
    ["no concurrent flags", [...clone(pgIndexes), newIndex("idx_new", ["name"])]],
    ["new concurrent", [...clone(pgIndexes), newIndex("idx_new", ["name"], { concurrently: true })]],
    ["existing concurrent", [{ ...clone(pgIndexes)[1], concurrently: true }, newIndex("idx_new", ["name"], { concurrently: true })]],
    ["primary and dropped concurrent", [newIndex("idx_pk", ["id"], { concurrently: true, isPrimary: true }), newIndex("idx_drop", ["id"], { concurrently: true, markedForDrop: true }), newIndex("idx_ok", ["id"], { concurrently: true })]],
  ];
  const inputs = [
    { name: "known, not partitioned", partitionStatusKnown: true, isPartitionedParent: false },
    { name: "unknown", partitionStatusKnown: false, isPartitionedParent: false },
    { name: "partitioned", partitionStatusKnown: true, isPartitionedParent: true },
  ];
  const normalize = [];
  for (const [name, indexes] of lists) {
    for (const input of inputs) {
      for (const databaseType of ["postgres", "gaussdb"]) {
        const scope = tseScope({ connection: { db_type: databaseType }, isPartitionedParent: input.isPartitionedParent, partitionStatusKnown: input.partitionStatusKnown });
        const caps = scope.structureCapabilities.value;
        const result = cia.normalizeUnsupportedConcurrentIndexes(clone(indexes), scope.concurrentIndexAvailabilityState);
        normalize.push({ name, inputs: input.name, databaseType, partitionStatusKnown: input.partitionStatusKnown, isPartitionedParent: input.isPartitionedParent, indexConcurrent: caps.indexConcurrent, createIndex: caps.createIndex, indexes: plain(indexes), result: plain(result) });
      }
    }
  }
  const timeouts = [];
  for (const configured of [0, 30, 60, 1800, 3600]) for (const has of [true, false]) timeouts.push({ configured, hasConcurrentIndexBuild: has, result: qt.queryTimeoutSecsForConcurrentIndex(configured, has) });

  const scripts = [];
  for (const statements of [[], ["SELECT 1;"], ["ALTER TABLE t ADD x int;  ", "CREATE INDEX i ON t (x);\n"], ["a", "b", "c"]]) {
    for (const databaseType of ["sqlserver", "mysql", null]) scripts.push({ statements, databaseType, result: batch.joinSqlStatementsForScript(statements, databaseType ?? undefined) });
  }
  return { timeoutFloorSecs: qt.CONCURRENT_INDEX_QUERY_TIMEOUT_SECS, availability, names, normalize, timeouts, joinSqlStatementsForScript: scripts };
}

// ---------------------------------------------------------------------------------------------
// Helpers no spec calls
// ---------------------------------------------------------------------------------------------
function helpersFixture() {
  const cases = [];
  const call = (fn, ...args) => {
    const entry = { fn, args: plain(args) };
    try {
      entry.result = plain(tss[fn](...args));
    } catch (error) {
      entry.throws = String(error?.message ?? error);
    }
    cases.push(entry);
  };
  for (const dialect of Object.keys(META)) {
    call("createIndexDrafts", clone(META[dialect].indexes));
    call("createForeignKeyDrafts", clone(META[dialect].foreignKeys));
    call("createTriggerDrafts", clone(META[dialect].triggers));
  }
  call("createIndexDrafts", [{ name: "i", columns: ["lower(a)"], is_unique: false, is_primary: false, index_type: null, included_columns: null, key_is_expression: [true], column_opclasses: ["text_pattern_ops"], constraint_backed: true }]);
  call("createForeignKeyDrafts", [
    { name: "fk_multi", column: "a", ref_schema: null, ref_table: "p", ref_column: "x", on_update: null, on_delete: null },
    { name: "fk_multi", column: "b", ref_schema: null, ref_table: "p", ref_column: "y", on_update: null, on_delete: null },
    { name: "fk_multi", column: "c", ref_schema: "other", ref_table: "p", ref_column: "z", on_update: null, on_delete: null },
    { name: "fk_other", column: "d", ref_schema: "", ref_table: "q", ref_column: "id", on_update: "CASCADE", on_delete: "" },
  ]);
  for (const [table, columns] of [
    ["orders", ["customer_id"]],
    ["orders", ["a", "b"]],
    ["", []],
    ["", ["x"]],
    ["  ", ["  "]],
    ['"Order Items"', ["[Line No]", "`sku`"]],
    ["schema.table", ["col-name", "col__name"]],
    ["t".repeat(70), ["c"]],
    ["t".repeat(30), ["c".repeat(40)]],
    ["名前", ["列"]],
  ]) {
    call("generateIndexName", table, columns);
    call("generateIndexName", table, columns, 10);
  }
  for (const [table, columns, existing, max] of [
    ["orders", ["a"], [], undefined],
    ["orders", ["a"], ["ORDERS_A_IDX"], undefined],
    ["orders", ["a"], ["orders_a_idx", "ORDERS_A_IDX_2", " orders_a_idx_3 "], undefined],
    ["t".repeat(70), ["c"], ["T".repeat(59) + "_IDX"], undefined],
    ["orders", ["a"], ["ORDERS_A_I"], 10],
    ["", [], ["x"], undefined],
  ]) {
    call("generateUniqueIndexName", table, columns, existing, ...(max === undefined ? [] : [max]));
  }
  for (const value of [null, undefined, "", " btree ", "Gin", "NONCLUSTERED COLUMNSTORE"]) call("normalizeStructureIndexType", value);
  for (const [l, r] of [
    ["btree", "BTREE"],
    [null, ""],
    [undefined, " "],
    ["hash", "btree"],
    [" Gist", "gist "],
  ])
    call("sameStructureIndexType", l, r);
  for (const [available, selected, search] of [
    [["a", "b", "c"], [], undefined],
    [["a", "b", "c"], ["b"], ""],
    [["a", "b"], ["gone", " ", "a"], undefined],
    [["Alpha", "beta", "GAMMA"], ["delta"], " A "],
    [["a", "a", "b"], ["b", "b"], "b"],
  ])
    call("filterStructureIndexColumnOptions", available, selected, ...(search === undefined ? [] : [search]));
  for (const columns of [[], ["a"], ["a", "b", "c"]]) call("toColumnNames", columns);
  for (const args of [
    ["conn", "db", "public", "users"],
    ["conn", "db", "db", "users"],
    [undefined, "db", undefined, undefined],
    ["", "", "", ""],
    ["conn", undefined, "s", "t"],
  ])
    call("buildStructureTargetLabel", ...args);
  const rows = [{ id: "a" }, { id: "b", markedForDrop: true }, { id: "c" }, { id: "d" }, { id: "e", markedForDrop: true }];
  for (const [anchor, current] of [
    ["a", "d"],
    ["d", "a"],
    ["c", "c"],
    ["b", "b"],
    ["missing", "c"],
    ["missing", "b"],
    ["a", "missing"],
    ["e", "a"],
  ])
    call("structureColumnSelectionRange", rows, anchor, current);
  for (const [selected, preferred] of [
    [["a", "c"], "c"],
    [["a", "c"], "x"],
    [["b"], "x"],
    [[], "a"],
    [["d", "a"], "e"],
    [["b", "e"], "b"],
  ])
    call("resolveColumnSelectionActiveId", rows, new Set(selected), preferred);
  for (const [base, params] of [
    ["varchar", "255"],
    ["varchar", ""],
    ["decimal", "10,2"],
    ["", "5"],
    [" int ", " 11 "],
    ["varchar(10)", "20"],
  ])
    call("combineDataType", base, params);
  for (const t of [undefined, "mysql", "postgres", "sqlserver", "oracle", "dameng", "sqlite", "clickhouse", "xugu", "informix"]) {
    for (const [base, params] of [
      ["varchar", "255"],
      ["varchar", ""],
      ["decimal", "10, 2"],
      ["decimal", " 10 , 2 "],
      ["varchar2", "64 char"],
      ["nvarchar", "max"],
      ["timestamp", "6"],
      ["interval day", "3"],
      ["int", "(11)"],
      ["enum", "'a','b'"],
    ])
      call("normalizeDataTypeParams", t, base, params);
  }
  for (const t of [undefined, ...TYPES]) call("supportsTableStructureExtendedProperties", t);
  return cases;
}

// ---------------------------------------------------------------------------------------------
// Column templates
// ---------------------------------------------------------------------------------------------
const TEMPLATE_DIALECTS = ["mysql", "postgres", "sqlserver", "oracle", "sqlite", "clickhouse", "informix", "firebird", "iris"];
const TEMPLATE_FIELDS = [
  "id | mysql:bigint | postgres:bigserial | sqlserver:bigint | oracle:NUMBER(19) | sqlite:integer | clickhouse:UInt64 | informix:bigserial | firebird:bigint | iris:BIGINT",
  "created_at | mysql:datetime | postgres:timestamptz | sqlserver:datetime2 | oracle:TIMESTAMP | sqlite:text | default:CURRENT_TIMESTAMP | comment:Created",
  "note | mysql:<empty> | postgres:text | required:false",
  "Email | mysql:varchar(255) | nullable:yes | comment:Login",
  "email | postgres:citext | default:''",
  "tenant | clickhouse:String | informix:varchar(64) | firebird:varchar(64) | iris:VARCHAR(64) | required:true",
  "  ",
  "| mysql:int",
  "plain",
];

function templatesFixture() {
  const cases = [];
  const run = (name, options) => {
    let counter = 0;
    const ids = [];
    const createId = () => {
      const id = `tpl-${++counter}`;
      ids.push(id);
      return id;
    };
    const result = tct.createTableColumnTemplateDrafts({ ...options, createId });
    cases.push({ name, templateId: options.templateId, databaseType: options.databaseType ?? null, columnNames: options.columnNames ? [...options.columnNames] : null, existingColumnNames: options.existingColumnNames ? [...options.existingColumnNames] : null, createIds: ids, result: plain(result) });
  };
  for (const databaseType of TEMPLATE_DIALECTS) {
    run("all fields", { templateId: tct.PRESET_FIELDS_TEMPLATE_ID, databaseType, columnNames: TEMPLATE_FIELDS });
    run("colliding existing names", { templateId: tct.PRESET_FIELDS_TEMPLATE_ID, databaseType, columnNames: TEMPLATE_FIELDS, existingColumnNames: ["ID", "created_AT", "other"] });
  }
  run("no database type", { templateId: tct.PRESET_FIELDS_TEMPLATE_ID, columnNames: TEMPLATE_FIELDS });
  run("unknown template", { templateId: "other", databaseType: "mysql", columnNames: TEMPLATE_FIELDS });
  run("default fields", { templateId: tct.PRESET_FIELDS_TEMPLATE_ID, databaseType: "mysql" });
  run("manticore not a template type", { templateId: tct.PRESET_FIELDS_TEMPLATE_ID, databaseType: "manticoresearch", columnNames: ["id | manticoresearch:bigint | mysql:int"] });
  return { presetFieldsTemplateId: tct.PRESET_FIELDS_TEMPLATE_ID, emptyDataType: tct.EMPTY_TABLE_COLUMN_TEMPLATE_DATA_TYPE, databaseTypes: [...tct.TABLE_COLUMN_TEMPLATE_DATABASE_TYPES], cases };
}

// ---------------------------------------------------------------------------------------------
// Draft samples (TSE:1375-1404 `createCurrentDraft`, verbatim)
// ---------------------------------------------------------------------------------------------
function draftSamplesFixture() {
  const samples = [];
  const build = (name, state, initialized = true) => {
    const scope = tseScope(state);
    samples.push({ name, draft: plain(scope.createCurrentDraft(initialized)) });
  };

  const mysql = baseState("mysql");
  mysql.columns[1].name = "email_address";
  mysql.columns.push(newColumn("nickname", "varchar(64)"));
  mysql.indexes[2].markedForDrop = true;
  Object.assign(mysql, {
    canBuildMysqlAutoIncrement: true,
    mysqlAutoIncrementValue: "200",
    originalMysqlAutoIncrementValue: "100",
    constraints: [],
    constraintsLoaded: false,
    triggersLoaded: true,
    loadedMetadataFacets: ["columns", "indexes", "comment"],
    scrollPositions: { columns: { scrollTop: 120, scrollLeft: 0 } },
    appliedInitialTabRequestId: 3,
  });
  build("mysql edit", mysql);

  const pg = baseState("postgres");
  pg.indexes.push(newIndex("idx_accounts_owner", ["owner_id"], { concurrently: true, columnOpclasses: [null] }));
  Object.assign(pg, {
    productVersion: "16.2",
    activeTab: "indexes",
    tableOwner: "bob",
    constraints: [{ name: "accounts_pkey", constraint_type: "PRIMARY KEY", definition: "PRIMARY KEY (id)", columns: ["id"], ref_columns: [], deferrable: false, initially_deferred: false, enabled: true, valid: true }],
    constraintsLoaded: true,
    triggersLoaded: false,
    loadedMetadataFacets: ["columns", "indexes", "constraints"],
    scrollPositions: { indexes: { scrollTop: 0, scrollLeft: 40 } },
  });
  build("postgres edit with concurrent new index", pg);

  build("postgres ddl draft", { ...baseState("postgres"), activeTab: "ddl", ddlDirty: true, ddlDraft: "ALTER TABLE accounts ADD x int;", ddlContent: "CREATE TABLE accounts (id integer);" });

  build("sqlserver create", {
    connection: CONNECTIONS.sqlserver,
    createMode: true,
    newTableName: "items",
    tableComment: "Items",
    columns: [
      { ...newColumn("id", "int"), isNullable: false, isPrimaryKey: true, extra: { identity: { seed: 1, increment: 1 } } },
      { ...newColumn("title", "nvarchar(100)"), comment: "Title" },
    ],
    indexes: [newIndex("IX_items_title", ["title"], { indexType: "NONCLUSTERED" })],
    foreignKeys: [],
    triggers: [],
    loadedMetadataFacets: [],
  }, false);

  const legacy = clone(samples[0].draft);
  delete legacy.dirty;
  delete legacy.constraints;
  delete legacy.constraintsLoaded;
  delete legacy.triggersLoaded;
  delete legacy.loadedMetadataFacets;
  delete legacy.scrollPositions;
  delete legacy.appliedInitialTabRequestId;
  delete legacy.ddlDraft;
  samples.push({ name: "legacy without dirty", draft: legacy });

  const future = clone(samples[1].draft);
  future.futureField = { nested: [1, "two", null] };
  future.columns[0].futureField = "column-level";
  future.indexes[0].futureField = 7;
  future.foreignKeys[0].futureField = true;
  samples.push({ name: "unknown keys", draft: future });
  return samples;
}

// ---------------------------------------------------------------------------------------------

async function harvestFixture() {
  const spec = globalThis.__specHarvest;
  const realIt = spec.it;
  const skipped = [];
  const it = (title, fn) => {
    if (SKIPPED_TESTS.includes(title)) {
      skipped.push(title);
      return;
    }
    return realIt(title, fn);
  };
  Object.assign(it, realIt);
  spec.it = it;
  spec.test = it;
  globalThis.__structureParityInSpecs(true);
  let cases;
  try {
    cases = await runSpecs(SPECS);
  } finally {
    globalThis.__structureParityInSpecs(false);
    spec.it = realIt;
    spec.test = realIt;
  }
  if (skipped.length !== SKIPPED_TESTS.length) throw new Error(`structure-parity: expected to skip ${SKIPPED_TESTS.length} tests, skipped ${skipped.length}`);
  const withIds = cases.filter((c) => c.module === TSS && c.fn in CREATE_ID_FNS);
  if (withIds.length !== createIdLog.length || withIds.some((c, i) => c.fn !== createIdLog[i].fn)) throw new Error(`structure-parity: ${withIds.length} copy/clone cases but ${createIdLog.length} createId logs`);
  withIds.forEach((c, i) => (c.createIds = createIdLog[i].ids));
  return { cases, skipped };
}

export async function buildFixture() {
  const { cases, skipped } = await harvestFixture();
  return {
    generatedBy: SCRIPT,
    databaseTypes: TYPES,
    tabs: TABS,
    capabilities: capabilitiesFixture(),
    metadataCapabilities: metadataCapabilitiesFixture(),
    harvest: cases,
    harvestSkipped: skipped,
    harvestedModules: Object.keys(HARVESTED),
    dataTypes: dataTypesFixture(),
    sfc: sfcFixture(),
    concurrent: concurrentFixture(),
    helpers: helpersFixture(),
    templates: templatesFixture(),
    draftSamples: draftSamplesFixture(),
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("structure-parity.mjs");
if (isMain) writeOrCheck(OUTPUT, await buildFixture(), SCRIPT);
