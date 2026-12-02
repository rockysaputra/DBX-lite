#!/usr/bin/env node
// Records how Vue's table structure editor UI logic behaves, as replayable cases for the GPUI
// structure editor (crates/dbx-gpui/src/structure_editor/, plan
// docs/superpowers/plans/2026-11-19-gpui-p3-4-structure-editor.md, R9: Task 3 writes the whole
// generator and Tasks 4, 6, 7 and 8 only replay their sections). Everything comes from the verbatim
// text of TableStructureEditor.vue's script (parity-harness `evalSfcDeclaration`) over stand-in
// refs, so the cases are the component's own answers. Paths are relative to apps/desktop/src.
//
// Sections (the first three are Task 3's, the others are replayed by the task named):
// - `columnGates`: every `isColumn*Disabled`, `isPrimaryKeyDisabled`, `canDropColumn` (and
//   `isManticoreColumnPropertyDisabled`) over a draft corpus, per dialect and create mode, with the
//   corpus keyless, keyed or all-new (`isPrimaryKeyDisabled` reads the other columns).
// - `columnFields`: `colLabels` (key, label key and width index) per dialect, plus the ordinal and
//   actions widths (`columnOrdinalIndicatorWidth`, `columnActionsWidth`) per density, row count and
//   drag controls.
// - `columnUpdates`: `updateColumnDataType`, `updateColumnDataTypeLength`,
//   `updateColumnDataTypeLengthUnit`, the MySQL enum value edits, `updatePostgresGeometryColumn`
//   (Task 3).
// - `rowOps` (Task 4): `canDragColumn`, `canDropColumnAt`, `columnContextMenuItems`,
//   `addItemForActiveTab`, `canAddColumn`, `usesLocalTableColumnOrder`.
// - `indexGates` (Task 6): `canEditIndexDraft`, `canEditIndexFilter`, `canEditIndexComment`,
//   `canDropIndex` per dialect, kind and loading flag, and `concurrentIndexCellTitle` over the 2^7
//   availability inputs.
// - `relationGates` (Task 7): `canEditForeignKeyDraft`, `canEditTriggerDraft`, `canEditForeignKeys`,
//   `canEditTriggers`, `isOracleTriggerEditor`, `isSqlServerTriggerEditor`.
// - `identity` (Task 3): the SQL Server identity functions.
// - `copyFields` (Task 5): `isCopySourceTable`, `copyableSourceColumns` ("already exists").
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/structure-ui-parity.mjs [--check]
import { join } from "node:path";
import { ROOT, evalSfcDeclaration, importVue, sfcDeclaration, sfcScript, sha256, writeOrCheck } from "./parity-harness.mjs";
import { plain } from "./spec-harvest.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/structure-ui-parity.json");
const SCRIPT = "scripts/gpui/structure-ui-parity.mjs";
process.env.TZ = "UTC";

const TSE = "components/structure/TableStructureEditor.vue";
const tsc = await importVue("lib/table/tableStructureCapabilities.ts");
const tmc = await importVue("lib/table/tableMetadataCapabilities.ts");
const tss = await importVue("lib/table/tableStructureEditorState.ts");
const cia = await importVue("lib/table/concurrentIndexAvailability.ts");
const jdbc = await importVue("lib/database/jdbcDialect.ts");

const clone = (value) => JSON.parse(JSON.stringify(value));
const ref = (value) => ({ value });
const computed = (fn) => ({
  get value() {
    return fn();
  },
});
/** `t` as the generator needs it: the key, with a count when the call has one. */
const t = (key, params) => (params && params.count !== undefined ? `${key}#${params.count}` : key);

const TSE_SCRIPT = sfcScript(TSE);
const tseDecl = (name) => sfcDeclaration(TSE_SCRIPT, name, TSE);

// ---------------------------------------------------------------------------------------------
// Dialects: the nine Lite ones (Q1 / Q5) and the generic editor's representatives.
// ---------------------------------------------------------------------------------------------
export const LITE_DIALECTS = ["mysql", "postgres", "sqlserver", "oracle", "sqlite", "clickhouse", "informix", "firebird", "iris"];
export const GENERIC_DIALECTS = ["dameng", "doris", "duckdb", "manticoresearch", "h2"];
const DIALECTS = [...LITE_DIALECTS, ...GENERIC_DIALECTS];
const CONNECTION_FOR = {
  mysql: { db_type: "mysql", driver_profile: "mysql" },
  sqlite: { db_type: "sqlite" },
};
const connectionFor = (dialect) => CONNECTION_FOR[dialect] ?? { db_type: dialect };

// ---------------------------------------------------------------------------------------------
// The scope the compiled TSE functions read
// ---------------------------------------------------------------------------------------------
const FUNCTIONS = [
  "isColumnNameDisabled",
  "isColumnTypeDisabled",
  "isColumnLengthDisabled",
  "columnLengthUnitOptions",
  "isColumnLengthUnitDisabled",
  "isColumnNullableDisabled",
  "isColumnDefaultDisabled",
  "isColumnCommentDisabled",
  "isColumnCharsetDisabled",
  "isPrimaryKeyDisabled",
  "canDropColumn",
  "isManticoreColumnPropertyDisabled",
  "canDragColumn",
  "canDropColumnAt",
  "columnContextMenuItems",
  "selectedColumnsInOrder",
  "addItemForActiveTab",
  "canEditIndexDraft",
  "canEditIndexFilter",
  "canEditIndexComment",
  "canDropIndex",
  "concurrentIndexCellTitle",
  "canEditForeignKeyDraft",
  "canEditTriggerDraft",
  "isSqlServerIdentityChecked",
  "canEditSqlServerIdentity",
  "clearSqlServerIdentity",
  "syncSqlServerIdentityForDataType",
  "ensureSqlServerIdentity",
  "setSqlServerIdentity",
  "parseOptionalNumberInput",
  "updateSqlServerIdentitySeed",
  "updateSqlServerIdentityIncrement",
  "isDamengIdentityChecked",
  "clearDamengIdentity",
  "syncDamengIdentityForDataType",
  "updateColumnDataType",
  "updateMysqlEnumValue",
  "addMysqlEnumValue",
  "removeMysqlEnumValue",
  "updateColumnDataTypeLength",
  "updatePostgresGeometryColumn",
  "updateColumnDataTypeLengthUnit",
  "isCopySourceTable",
];
const CONSTS = [
  "columnEditorControls",
  "supportsCharacterLengthUnits",
  "usesMysql8SafeDefaults",
  "structureDialect",
  "showCharacterSet",
  "showExtendedProperties",
  "canAddColumn",
  "usesLocalTableColumnOrder",
  "canShowColumnDragControls",
  "canEditForeignKeys",
  "canEditTriggers",
  "isOracleTriggerEditor",
  "isSqlServerTriggerEditor",
  "extendedPropertiesColumnIndex",
  "actionButtonGap",
  "columnOrdinalIndicatorGap",
  "columnOrdinalIndicatorTrailingChrome",
  "columnActionButtonCount",
  "columnOrdinalIndicatorWidth",
  "columnActionsWidth",
  "colLabels",
  "copyableSourceColumns",
];
// `structureCapabilities` and `structureDialect` come from the real capability table. A const the
// scope already defines is not compiled again.
const OWN = new Set(["structureDialect", "showExtendedProperties"]);

const SCOPES = new Map();

/**
 * A scope over `state` with every function and const above compiled from the Vue text. Compiling
 * runs esbuild per declaration, so one scope per connection is kept and its refs are reassigned.
 */
function uiScope(state) {
  const key = JSON.stringify(state.connection);
  let scope = SCOPES.get(key);
  if (!scope) {
    scope = buildScope(state.connection);
    SCOPES.set(key, scope);
  }
  scope.databaseType.value = jdbc.tableStructureDatabaseTypeForConnection(state.connection);
  scope.isCreateMode.value = !!state.createMode;
  scope.props.tableName = state.tableName ?? "";
  scope.columns.value = state.columns ?? [];
  scope.indexes.value = state.indexes ?? [];
  scope.loading.value = !!state.loading;
  scope.saving.value = !!state.saving;
  scope.indexesLoading.value = !!state.indexesLoading;
  scope.foreignKeysLoading.value = !!state.foreignKeysLoading;
  scope.triggersLoading.value = !!state.triggersLoading;
  scope.activeTab.value = state.activeTab ?? "columns";
  scope.selectedColumnIds.value = new Set(state.selectedColumnIds ?? []);
  scope.copySourceColumns.value = state.copySourceColumns ?? [];
  scope.structureDensityMetric.value = state.metric;
  scope.__calls.length = 0;
  return scope;
}

function buildScope(stateConnection) {
  const state = { connection: stateConnection };
  const connection = ref(state.connection);
  const databaseType = ref(jdbc.tableStructureDatabaseTypeForConnection(state.connection));
  const calls = [];
  const holder = { availability: undefined };
  const scope = {
    computed,
    t,
    JSON,
    Number,
    Math,
    Array,
    Set,
    String,
    Number_: Number,
    getTableStructureCapabilities: tsc.getTableStructureCapabilities,
    canAddTableStructureColumn: tsc.canAddTableStructureColumn,
    supportsLocalTableColumnReorder: tsc.supportsLocalTableColumnReorder,
    getColumnEditorControls: tss.getColumnEditorControls,
    supportsTableStructureExtendedProperties: tss.supportsTableStructureExtendedProperties,
    getDataTypeLengthUnitOptions: tss.getDataTypeLengthUnitOptions,
    dataTypeBaseInputValue: tss.dataTypeBaseInputValue,
    dataTypeLengthInputValue: tss.dataTypeLengthInputValue,
    dataTypeLengthUnitValue: tss.dataTypeLengthUnitValue,
    isDataTypeLengthDisabled: tss.isDataTypeLengthDisabled,
    isMysqlCharacterDataType: tss.isMysqlCharacterDataType,
    isMysqlEnumDataType: tss.isMysqlEnumDataType,
    mysqlEnumDataType: tss.mysqlEnumDataType,
    isProtectedManticoreIdColumn: tss.isProtectedManticoreIdColumn,
    canEditManticoreColumnProperties: tss.canEditManticoreColumnProperties,
    isSqlServerIdentityCompatibleDataType: tss.isSqlServerIdentityCompatibleDataType,
    isDamengIdentityCompatibleDataType: tss.isDamengIdentityCompatibleDataType,
    combineDataTypeForDatabase: tss.combineDataTypeForDatabase,
    combineDataTypeForDatabaseWithLengthUnit: tss.combineDataTypeForDatabaseWithLengthUnit,
    combinePostgresGeometryType: tss.combinePostgresGeometryType,
    getDefaultLengthForType: tss.getDefaultLengthForType,
    canEditStructuredTriggerDraft: tss.canEditStructuredTriggerDraft,
    tableStructureIdentifierComparisonKey: tss.tableStructureIdentifierComparisonKey,
    getConcurrentIndexAvailability: cia.getConcurrentIndexAvailability,
    // Icons the context menu items carry.
    RefreshCw: "RefreshCw",
    Copy: "Copy",
    Trash2: "Trash2",
    connection,
    databaseType,
    isCreateMode: ref(false),
    props: { tableName: "" },
    columns: ref([]),
    indexes: ref([]),
    loading: ref(false),
    saving: ref(false),
    indexesLoading: ref(false),
    foreignKeysLoading: ref(false),
    triggersLoading: ref(false),
    activeTab: ref("columns"),
    selectedColumnIds: ref(new Set()),
    copySourceColumns: ref([]),
    isPartitionedParent: ref(false),
    partitionStatusKnown: ref(true),
    structureDensityMetric: ref(undefined),
    // `concurrentIndexCellTitle` over a given availability (the 2^7 inputs).
    concurrentIndexAvailability: (index) => (holder.availability ? holder.availability(index) : { enabled: false, reason: "unknown" }),
    // Side effects the cases only count.
    addColumn: () => calls.push("addColumn"),
    addIndex: () => calls.push("addIndex"),
    addForeignKey: () => calls.push("addForeignKey"),
    addTrigger: () => calls.push("addTrigger"),
    copyColumnRows: () => {},
    toggleDropColumn: () => {},
    dropOrRemoveColumns: () => {},
  };
  scope.structureCapabilities = computed(() => tsc.getTableStructureCapabilities(databaseType.value, connection.value?.db_type, connection.value?.database_info?.productVersion));
  scope.structureDialect = computed(() => scope.structureCapabilities.value.dialect);
  scope.showExtendedProperties = computed(() => tss.supportsTableStructureExtendedProperties(databaseType.value));
  scope.tableMetadataCapabilities = computed(() => tmc.getTableMetadataCapabilities(databaseType.value));
  for (const name of CONSTS) if (!OWN.has(name)) scope[name] = evalSfcDeclaration(tseDecl(name), name, scope, TSE);
  for (const name of FUNCTIONS) if (!(name in scope)) scope[name] = evalSfcDeclaration(tseDecl(name), name, scope, TSE);
  scope.__calls = calls;
  scope.__holder = holder;
  return scope;
}

// ---------------------------------------------------------------------------------------------
// Draft corpus
// ---------------------------------------------------------------------------------------------
const col = (name, data_type, extra = {}) => ({ name, data_type, is_nullable: true, column_default: null, is_primary_key: false, extra: null, comment: null, ...extra });
/** Metadata rows (existing columns) over every data type family the gates look at. */
const META_COLUMNS = [
  col("id", "int", { is_nullable: false, is_primary_key: true }),
  col("title", "varchar(255)", { character_set: "utf8mb4", collation: "utf8mb4_general_ci" }),
  col("body", "text"),
  col("status", "enum('a','b')", { enum_values: ["a", "b"] }),
  col("amount", "decimal(10,2)"),
  col("shape", "geometry(Point,4326)"),
];
const KEYLESS = META_COLUMNS.map((c) => ({ ...c, is_primary_key: false, is_nullable: c.name === "id" ? false : c.is_nullable }));
const newColumn = (name, dataType, extra = {}) => ({ id: `new:${name}`, name, dataType, isNullable: true, defaultValue: "", comment: "", isPrimaryKey: false, extra: {}, markedForDrop: false, ...extra });

/** Corpus variants: `keyed` has an original primary key, `keyless` none, `new` only new columns. */
function corpus(kind, databaseType) {
  if (kind === "new") {
    return [
      newColumn("a", "int"),
      newColumn("b", "varchar(40)"),
      newColumn("c", "text"),
      newColumn("pk", "bigint", { isPrimaryKey: true, isNullable: false }),
      newColumn("e", "enum('x','y')", { enumValues: ["x", "y"] }),
      newColumn("f", "geometry(Point,4326)"),
      newColumn("g", "decimal(10,2)"),
      newColumn("h", "int", { markedForDrop: true }),
    ];
  }
  const rows = tss.createColumnDrafts(clone(kind === "keyed" ? META_COLUMNS : KEYLESS), databaseType);
  const dropped = { ...clone(rows[1]), id: "existing:dropped", name: "dropped", markedForDrop: true };
  const pkNew = newColumn("added", "int", { isPrimaryKey: true, isNullable: false });
  const nonPkNew = newColumn("added_text", "varchar(20)");
  return [...rows, dropped, pkNew, nonPkNew];
}

const CORPUS_KINDS = ["keyed", "keyless", "new"];

function columnGatesFixture() {
  const cases = [];
  for (const dialect of DIALECTS) {
    for (const createMode of [false, true]) {
      for (const kind of CORPUS_KINDS) {
        if (createMode && kind !== "new") continue;
        const connection = connectionFor(dialect);
        const databaseType = jdbc.tableStructureDatabaseTypeForConnection(connection);
        const columns = corpus(kind, databaseType);
        const scope = uiScope({ connection, createMode, columns });
        cases.push({
          dialect,
          databaseType: databaseType ?? null,
          connectionDbType: connection.db_type,
          createMode,
          corpus: kind,
          columns: plain(columns),
          gates: columns.map((column) => ({
            name: scope.isColumnNameDisabled(column),
            type: scope.isColumnTypeDisabled(column),
            length: scope.isColumnLengthDisabled(column),
            lengthUnit: scope.isColumnLengthUnitDisabled(column),
            lengthUnitOptions: plain(scope.columnLengthUnitOptions(column)),
            nullable: scope.isColumnNullableDisabled(column),
            defaultValue: scope.isColumnDefaultDisabled(column),
            comment: scope.isColumnCommentDisabled(column),
            charset: scope.isColumnCharsetDisabled(column),
            primaryKey: scope.isPrimaryKeyDisabled(column),
            canDrop: scope.canDropColumn(column),
            manticoreProperty: scope.isManticoreColumnPropertyDisabled(column),
          })),
        });
      }
    }
  }
  return cases;
}

// ---------------------------------------------------------------------------------------------
// Visible fields and widths
// ---------------------------------------------------------------------------------------------
function columnFieldsFixture() {
  const dialects = [];
  for (const dialect of DIALECTS) {
    const connection = connectionFor(dialect);
    const scope = uiScope({ connection, columns: [] });
    dialects.push({
      dialect,
      databaseType: scope.databaseType.value ?? null,
      connectionDbType: connection.db_type,
      controls: plain(scope.columnEditorControls.value),
      showCharacterSet: scope.showCharacterSet.value,
      showExtendedProperties: scope.showExtendedProperties.value,
      supportsCharacterLengthUnits: scope.supportsCharacterLengthUnits.value,
      labels: plain(scope.colLabels.value),
    });
  }
  // The ordinal indicator and the actions column width (`TSE:1036-1049`), per density, row count and
  // drag controls (create mode shows them on every dialect).
  const metrics = {
    compact: structureMetric("compact"),
    standard: structureMetric("standard"),
    comfortable: structureMetric("comfortable"),
  };
  const widths = [];
  for (const [density, metric] of Object.entries(metrics)) {
    for (const rows of [0, 1, 9, 10, 99, 100, 1000]) {
      for (const createMode of [true, false]) {
        const connection = connectionFor("mysql");
        const scope = uiScope({ connection, createMode, columns: Array.from({ length: rows }, (_, i) => newColumn(`c${i}`, "int")), metric });
        widths.push({
          density,
          rows,
          createMode,
          dragControls: scope.canShowColumnDragControls.value,
          actionButtonCount: scope.columnActionButtonCount.value,
          ordinalIndicatorWidth: scope.columnOrdinalIndicatorWidth.value,
          actionsWidth: scope.columnActionsWidth.value,
        });
      }
    }
  }
  return { dialects, widths };
}

/** `metricsForDensity(density)`, compiled from the SFC. */
function structureMetric(density) {
  const probe = { computed };
  probe.structureDensityValues = evalSfcDeclaration(tseDecl("structureDensityValues"), "structureDensityValues", probe, TSE);
  probe.structureDensityMetrics = evalSfcDeclaration(tseDecl("structureDensityMetrics"), "structureDensityMetrics", probe, TSE);
  probe.metricsForDensity = evalSfcDeclaration(tseDecl("metricsForDensity"), "metricsForDensity", probe, TSE);
  return plain(probe.metricsForDensity(density));
}

// ---------------------------------------------------------------------------------------------
// Draft updates the cells commit
// ---------------------------------------------------------------------------------------------
function columnUpdatesFixture() {
  const cases = [];
  const connections = [
    ["mysql", { db_type: "mysql", driver_profile: "mysql" }],
    ["mariadb", { db_type: "mysql", driver_profile: "mariadb" }],
    ["postgres", { db_type: "postgres" }],
    ["sqlserver", { db_type: "sqlserver" }],
    ["oracle", { db_type: "oracle" }],
    ["sqlite", { db_type: "sqlite" }],
    ["clickhouse", { db_type: "clickhouse" }],
    ["dameng", { db_type: "dameng" }],
  ];
  const baseDrafts = (dialect) => {
    const mk = (name, dataType, extra = {}) => newColumn(name, dataType, extra);
    return [
      mk("plain", "int"),
      mk("text", "varchar(100)", { characterSet: "utf8mb4", collation: "utf8mb4_bin" }),
      mk("enum", "enum('a','b')", { enumValues: ["a", "b"] }),
      mk("identity", "int", { extra: { autoIncrement: true, identity: { seed: 5, increment: 2 } }, isNullable: false }),
      mk("geom", "geometry(Point,4326)"),
      mk("unit", dialect === "oracle" ? "varchar2(20 CHAR)" : "varchar(20)"),
    ];
  };
  for (const [dialect, connection] of connections) {
    const databaseType = jdbc.tableStructureDatabaseTypeForConnection(connection);
    const ops = [];
    const bases = ["int", "varchar", "text", "enum", "ENUM", "decimal", "datetime", "geometry", "nvarchar", "varchar2", "uniqueidentifier", "  VarChar  "];
    for (const base of bases) ops.push(["updateColumnDataType", [base]]);
    for (const length of ["", "10", "255", "10,2", "max", " 8 ", "abc"]) ops.push(["updateColumnDataTypeLength", [length]]);
    for (const unit of ["", "CHAR", "BYTE", "__default", null, "other"]) ops.push(["updateColumnDataTypeLengthUnit", [unit]]);
    for (const [index, value] of [[0, "z"], [1, "y"], [5, "q"], [-1, "x"]]) ops.push(["updateMysqlEnumValue", [index, value]]);
    ops.push(["addMysqlEnumValue", []]);
    for (const index of [0, 1, 5]) ops.push(["removeMysqlEnumValue", [index]]);
    for (const [geometry, srid] of [["Point", "4326"], ["", "4326"], ["LineString", ""], ["", ""]]) ops.push(["updatePostgresGeometryColumn", [geometry, srid]]);
    for (const [fn, args] of ops) {
      const drafts = baseDrafts(dialect);
      const scope = uiScope({ connection, columns: drafts });
      for (let index = 0; index < drafts.length; index++) {
        const draft = clone(drafts[index]);
        const target = [draft];
        scope.columns.value = target;
        // The function mutates its argument, as the Vue handlers do.
        const before = clone(draft);
        scope[fn](draft, ...args);
        cases.push({ dialect, databaseType: databaseType ?? null, connectionDbType: connection.db_type, driverProfile: connection.driver_profile ?? null, fn, args: plain(args), before: plain(before), after: plain(draft) });
      }
    }
  }
  return cases;
}

// ---------------------------------------------------------------------------------------------
// Row operations
// ---------------------------------------------------------------------------------------------
function rowOpsFixture() {
  const cases = [];
  for (const dialect of DIALECTS) {
    for (const createMode of [false, true]) {
      const connection = connectionFor(dialect);
      const databaseType = jdbc.tableStructureDatabaseTypeForConnection(connection);
      // The whole corpus: existing rows, a dropped row, then new rows (the Restore menu, a drop that
      // would cross a dimmed row, and new rows mixed with existing ones are all replayed).
      const columns = createMode ? corpus("new", databaseType) : corpus("keyed", databaseType);
      const flagSets = [
        { loading: false, saving: false },
        { loading: true, saving: false },
        { loading: false, saving: true },
      ].slice(0, 3);
      for (const flags of flagSets) {
        const scope = uiScope({ connection, createMode, columns, ...flags });
        const count = columns.length;
        const canDrag = columns.map((_, i) => scope.canDragColumn(i));
        // Every (source, insertion) pair, plus out-of-range and non-integer sources.
        const canDrop = [];
        for (let source = -1; source <= count; source++) for (let insertion = -1; insertion <= count + 1; insertion++) canDrop.push({ source, insertion, result: scope.canDropColumnAt(source, insertion) });
        // The context menu: the row alone, then inside a two-row batch selection.
        const menus = [];
        for (let index = 0; index < count; index++) {
          const selections = [[], [columns[index].id, columns[(index + 1) % count].id]];
          for (const selected of selections) {
            const s = uiScope({ connection, createMode, columns, selectedColumnIds: selected, ...flags });
            const items = s.columnContextMenuItems(columns[index]);
            menus.push({ column: columns[index].id, selected, items: items.map((item) => ({ label: item.label, icon: item.icon, variant: item.variant ?? null, disabled: !!item.disabled })) });
          }
        }
        cases.push({
          dialect,
          databaseType: databaseType ?? null,
          connectionDbType: connection.db_type,
          createMode,
          ...flags,
          columns: plain(columns),
          canAddColumn: scope.canAddColumn.value,
          usesLocalTableColumnOrder: scope.usesLocalTableColumnOrder.value,
          canShowColumnDragControls: scope.canShowColumnDragControls.value,
          canDrag,
          canDrop,
          menus,
        });
      }
      // `addItemForActiveTab` per tab and loading flag.
      for (const tab of ["columns", "indexes", "foreignKeys", "constraints", "triggers", "ddl"]) {
        for (const triggersLoading of [false, true]) {
          const scope = uiScope({ connection, createMode, columns, activeTab: tab, triggersLoading });
          const result = scope.addItemForActiveTab();
          cases.push({ dialect, databaseType: databaseType ?? null, connectionDbType: connection.db_type, createMode, addItem: { tab, triggersLoading, result, called: [...scope.__calls] } });
        }
      }
    }
  }
  return cases;
}

// ---------------------------------------------------------------------------------------------
// Index gates
// ---------------------------------------------------------------------------------------------
const newIndex = (name, extra = {}) => ({ id: `new:${name}`, name, columns: ["id"], isUnique: false, isPrimary: false, filter: "", indexType: "", includedColumns: [], comment: "", markedForDrop: false, ...extra });

function indexGatesFixture() {
  const cases = [];
  const meta = [
    { name: "idx_a", columns: ["id"], is_unique: false, is_primary: false, index_type: "BTREE" },
    { name: "PRIMARY", columns: ["id"], is_unique: true, is_primary: true, index_type: "BTREE" },
  ];
  for (const dialect of DIALECTS) {
    const connection = connectionFor(dialect);
    const databaseType = jdbc.tableStructureDatabaseTypeForConnection(connection);
    const existing = tss.createIndexDrafts(clone(meta));
    const indexes = [...existing, { ...clone(existing[0]), id: "existing:dropped", markedForDrop: true }, newIndex("added"), newIndex("added_dropped", { markedForDrop: true }), newIndex("added_primary", { isPrimary: true })];
    for (const indexesLoading of [false, true]) {
      const scope = uiScope({ connection, columns: [], indexes, indexesLoading });
      cases.push({
        dialect,
        databaseType: databaseType ?? null,
        connectionDbType: connection.db_type,
        indexesLoading,
        indexes: plain(indexes),
        gates: indexes.map((index) => ({
          canEditDraft: scope.canEditIndexDraft(index),
          canEditFilter: scope.canEditIndexFilter(index),
          canEditComment: scope.canEditIndexComment(index),
          canDrop: scope.canDropIndex(index),
        })),
      });
    }
  }
  // `concurrentIndexCellTitle` over the 2^7 availability inputs (its decision is the pure
  // `getConcurrentIndexAvailability` plus the loading rule, `TSE:3481-3521`).
  const keys = ["hasOriginal", "isPrimary", "markedForDrop", "isPartitionedParent", "partitionStatusKnown", "supportsIndexConcurrent", "supportsCreateIndex"];
  const titles = [];
  for (let bits = 0; bits < 1 << keys.length; bits++) {
    const input = Object.fromEntries(keys.map((key, i) => [key, !!(bits & (1 << i))]));
    const scope = uiScope({ connection: connectionFor("postgres"), columns: [] });
    scope.__holder.availability = () => cia.getConcurrentIndexAvailability(input);
    titles.push({ input, availability: plain(cia.getConcurrentIndexAvailability(input)), title: scope.concurrentIndexCellTitle(newIndex("x")) });
    scope.__holder.availability = undefined;
  }
  return { cases, titles };
}

// ---------------------------------------------------------------------------------------------
// Foreign key and trigger gates
// ---------------------------------------------------------------------------------------------
function relationGatesFixture() {
  const cases = [];
  const fkMeta = [{ name: "fk_a", column: "id", ref_schema: null, ref_table: "t", ref_column: "id", on_update: "CASCADE", on_delete: "SET NULL" }];
  const triggerMeta = [{ name: "trg_a", event: "INSERT", timing: "BEFORE", statement: "SELECT 1" }];
  for (const dialect of DIALECTS) {
    const connection = connectionFor(dialect);
    const databaseType = jdbc.tableStructureDatabaseTypeForConnection(connection);
    const fks = tss.createForeignKeyDrafts(clone(fkMeta));
    const foreignKeys = [...fks, { ...clone(fks[0]), id: "existing:dropped", markedForDrop: true }, { id: "new:fk", name: "", column: "", refSchema: "", refTable: "", refColumn: "", onUpdate: "", onDelete: "", markedForDrop: false }];
    const tr = tss.createTriggerDrafts(clone(triggerMeta));
    const triggers = [...tr, { ...clone(tr[0]), id: "existing:dropped", markedForDrop: true }, { id: "new:trg", name: "", timing: "BEFORE", event: "INSERT", statement: "", markedForDrop: false }];
    for (const loading of [false, true]) {
      const scope = uiScope({ connection, columns: [], foreignKeysLoading: loading, triggersLoading: loading });
      cases.push({
        dialect,
        databaseType: databaseType ?? null,
        connectionDbType: connection.db_type,
        loading,
        canEditForeignKeys: scope.canEditForeignKeys.value,
        canEditTriggers: scope.canEditTriggers.value,
        isOracleTriggerEditor: scope.isOracleTriggerEditor.value,
        isSqlServerTriggerEditor: scope.isSqlServerTriggerEditor.value,
        foreignKeys: plain(foreignKeys),
        triggers: plain(triggers),
        foreignKeyGates: foreignKeys.map((fk) => scope.canEditForeignKeyDraft(fk)),
        triggerGates: triggers.map((trigger) => scope.canEditTriggerDraft(trigger)),
      });
    }
  }
  return cases;
}

// ---------------------------------------------------------------------------------------------
// SQL Server identity
// ---------------------------------------------------------------------------------------------
function identityFixture() {
  const connection = { db_type: "sqlserver" };
  const databaseType = jdbc.tableStructureDatabaseTypeForConnection(connection);
  const types = ["int", "bigint", "tinyint", "decimal(18,0)", "decimal(18,2)", "varchar(10)", "uniqueidentifier", "datetime", "INT", " int "];
  const extras = [{}, { autoIncrement: true }, { identity: { seed: 3, increment: 4 } }, { autoIncrement: true, identity: { seed: 1, increment: 1 } }];
  const originals = [false, true];
  const states = [];
  for (const dataType of types) {
    for (const extra of extras) {
      for (const hasOriginal of originals) {
        for (const markedForDrop of [false, true]) {
          const draft = newColumn("c", dataType, { extra: clone(extra), markedForDrop });
          if (hasOriginal) draft.original = { name: "c", data_type: dataType, is_nullable: true, column_default: null, is_primary_key: false, extra: null };
          states.push(draft);
        }
      }
    }
  }
  const cases = states.map((draft) => {
    const scope = uiScope({ connection, columns: [draft] });
    const on = clone(draft);
    scope.setSqlServerIdentity(on, true);
    const off = clone(draft);
    scope.setSqlServerIdentity(off, false);
    const seeds = ["", "5", " 7 ", "-3", "abc", "1.5", 9];
    const seedResults = seeds.map((value) => {
      const next = clone(draft);
      scope.updateSqlServerIdentitySeed(next, value);
      const incr = clone(draft);
      scope.updateSqlServerIdentityIncrement(incr, value);
      return { value, seed: plain(next), increment: plain(incr) };
    });
    // The data-type edits sync the identity (`syncSqlServerIdentityForDataType`).
    const sync = ["int", "varchar", "bigint", "uniqueidentifier"].map((base) => {
      const next = clone(draft);
      scope.updateColumnDataType(next, base);
      return { base, after: plain(next) };
    });
    return { draft: plain(draft), checked: scope.isSqlServerIdentityChecked(draft), canEdit: scope.canEditSqlServerIdentity(draft), on: plain(on), off: plain(off), seedResults, sync };
  });
  return { databaseType: databaseType ?? null, cases };
}

// ---------------------------------------------------------------------------------------------
// Copy Fields
// ---------------------------------------------------------------------------------------------
function copyFieldsFixture() {
  const cases = [];
  const source = [col("ID", "int"), col("Name", "varchar(20)", { comment: "n" }), col("name", "text"), col("Extra", "int"), col("  padded  ", "int")];
  const tables = ["Users", "users", "orders", "ORDERS", "  Users ", ""];
  for (const dialect of DIALECTS) {
    for (const createMode of [false, true]) {
      const connection = connectionFor(dialect);
      const databaseType = jdbc.tableStructureDatabaseTypeForConnection(connection);
      const columns = [newColumn("id", "int"), newColumn("NAME", "int"), newColumn("extra", "int", { markedForDrop: true }), newColumn("padded", "int")];
      const tableName = createMode ? "" : "Users";
      const scope = uiScope({ connection, createMode, tableName, columns, copySourceColumns: source });
      cases.push({
        dialect,
        databaseType: databaseType ?? null,
        connectionDbType: connection.db_type,
        createMode,
        tableName,
        columns: plain(columns),
        source: plain(source),
        copyable: scope.copyableSourceColumns.value.map((item) => ({ name: item.column.name, alreadyExists: item.alreadyExists })),
        sourceTables: tables.map((name) => ({ name, isCopySourceTable: scope.isCopySourceTable({ name }) })),
      });
    }
  }
  return cases;
}

const FUNCTION_HASHES = Object.fromEntries([...FUNCTIONS, ...CONSTS].map((name) => [`TableStructureEditor.vue#${name}`, sha256(tseDecl(name))]));

export function buildFixture() {
  return {
    generatedBy: SCRIPT,
    liteDialects: LITE_DIALECTS,
    genericDialects: GENERIC_DIALECTS,
    columnGates: columnGatesFixture(),
    columnFields: columnFieldsFixture(),
    columnUpdates: columnUpdatesFixture(),
    rowOps: rowOpsFixture(),
    indexGates: indexGatesFixture(),
    relationGates: relationGatesFixture(),
    identity: identityFixture(),
    copyFields: copyFieldsFixture(),
    sourceHashes: FUNCTION_HASHES,
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("structure-ui-parity.mjs");
if (isMain) writeOrCheck(OUTPUT, buildFixture(), SCRIPT);
