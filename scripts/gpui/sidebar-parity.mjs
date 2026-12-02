#!/usr/bin/env node
// Records how the Vue connection tree builds, orders, searches and navigates its nodes, as
// replayable cases for the GPUI sidebar (crates/dbx-gpui/tests/sidebar_parity.rs), and generates
// the Rust tables the sidebar reads (crates/dbx-gpui/src/sidebar/tables_generated.rs). Every
// output comes from the real modules (paths relative to apps/desktop/src), never a copy:
//
// - folders / FOLDER_DEFS / DATABASE_TYPE_OBJECTS: lib/table/tableTree.ts
//   `buildObjectGroupPlaceholderNodes` + `objectTypesForGroupNode` (groupDefs order),
//   lib/database/databaseObjectCapabilities.ts `sidebarObjectKindsForDatabase`,
//   lib/database/databaseFeatureSupport.ts `usesTreeSchemaMode`, lib/database/jdbcDialect.ts
//   `connectionUsesDatabaseObjectTreeMode` / `connectionUsesConnectionRootSchemaMode`,
//   lib/table/tableMetadataCapabilities.ts, lib/database/databaseUserAdmin.ts
//   `connectionSupportsDatabaseUserAdmin`, the manifest trait sets (databaseCapabilitySets.ts).
//   The Rust tables are derived by calling those functions for every manifest db type.
// - databaseNodes: lib/database/databaseTree.ts + sqlServerTree.ts, with `includeDefaultWhenEmpty`
//   computed as stores/connectionStore.ts:4532 does.
// - tableNodes: tableTree.ts `buildTableTreeNodes`, `buildGroupedObjectTreeNodes`,
//   databaseObjectCapabilities.ts `normalizeSidebarObjectKind`.
// - tableChildGroups: stores/connectionStore.ts `loadTableGroups` (CS:6267-6412), run in the real
//   Pinia store (no backend call happens on this path for the recorded types).
// - ordering: lib/sidebar/sidebarNodeOrdering.ts, databaseTree.ts `compareSidebarNames`,
//   lib/sidebar/connectionListSort.ts.
// - flatten: composables/useFlatTree.ts `flattenTree`.
// - layoutOps: lib/sidebar/sidebarLayout.ts (uuid() made deterministic: `uuid-1`, `uuid-2`, ...
//   per case, by stubbing crypto.randomUUID before the import).
// - pins: lib/app/pinnedItems.ts.
// - cacheEnvelope: lib/metadata/schemaTreeCache.ts.
// - search / searchTree: lib/sidebar/sidebarSearch.ts, lib/common/searchPattern.ts,
//   lib/sidebar/sidebarSearchTree.ts.
// - rowAction / doubleClickAction / copyName: lib/sidebar/treeNodeClick.ts.
// - arrowNav: lib/sidebar/sidebarTreeArrowNavigation.ts over `flattenTree` rows.
// - typeSearch: lib/sidebar/sidebarTypeSearch.ts. deleteShortcut: sidebarTreeDeleteShortcut.ts.
// - leafTypes / pinnableTypes: sidebarTreeItemLayout.ts `canTreeNodeExpand` / `canTreeNodePin` /
//   `canTreeNodeShowExpander` over every TreeNodeType (types/database.ts).
// - iconTable: TreeItem.vue `getIconInfo` (TI:237-418). It is SFC-local, so its text is recorded
//   under `sfcSources` (`--check` fails when Vue edits it) and the same text is evaluated, type
//   annotations stripped by esbuild, in a strict scope: every free name must be provided.
// - icons: every Lucide component the tree, its header, search row and menus import, resolved to
//   the Lucide file name through @lucide/vue's export map (aliases like Loader2 -> loader-circle).
// - PALETTE: node_modules/tailwindcss/theme.css oklch colours converted to sRGB (OKLab -> linear
//   sRGB, per-channel clip, sRGB transfer, round). P2.3's list plus P2.4 Task 5's extension.
// - sfcSourceHashes: SHA-256 of the SidebarTreeRuntimeHost.vue menu factories ported by hand in
//   sidebar/menus.rs (P2.3 Task 9); `--check` fails when Vue edits one.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/sidebar-parity.mjs [--check] [--out <root>]
//
// `--out <root>` writes (or checks) both files under another root instead of the repo (tests).
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { evalLocalFunctions, extractFunction, scriptOf } from "./source-eval.mjs";
import { compactJson } from "./compact-json.mjs";
import { buildMenuCaps, renderMenuCaps } from "./sidebar-menu-caps.mjs";
import { installFakeTauri, installViteEnv, quietly } from "./fake-tauri.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const src = join(root, "apps/desktop/src");
export const FIXTURE = "crates/dbx-gpui/tests/fixtures/sidebar-parity.json";
export const TABLES = "crates/dbx-gpui/src/sidebar/tables_generated.rs";
const GENERATED_BY = "scripts/gpui/sidebar-parity.mjs";
const TI = join(src, "components/sidebar/TreeItem.vue");
const RH = join(src, "components/sidebar/SidebarTreeRuntimeHost.vue");

// ---------- deterministic uuid() (lib/common/utils.ts uses crypto.randomUUID) ----------
let uuidCounter = 0;
globalThis.crypto.randomUUID = () => `uuid-${++uuidCounter}`;
const resetUuid = () => {
  uuidCounter = 0;
};

// The stores reach the backend through @tauri-apps/api; serve it in-process (strict: an unserved
// command fails the generator). Installed before any store import.
installViteEnv();
const fake = installFakeTauri();

/** The clock every recorded timestamp uses. */
const NOW = Date.parse("2026-11-07T12:00:00.000Z");

/** Runs `fn` with `Date.now()` and `new Date()` pinned to `ms`, so cache envelopes are deterministic. */
async function withFixedClock(ms, fn) {
  const RealDate = globalThis.Date;
  class FixedDate extends RealDate {
    constructor(...args) {
      super(...(args.length ? args : [ms]));
    }
    static now() {
      return ms;
    }
  }
  globalThis.Date = FixedDate;
  try {
    return await fn();
  } finally {
    globalThis.Date = RealDate;
  }
}

function findTreeNode(nodes, id) {
  for (const n of nodes) {
    if (n.id === id) return n;
    const found = n.children && findTreeNode(n.children, id);
    if (found) return found;
  }
  return undefined;
}

// ---------- storeLoads scenarios: canned backend data per db type ----------
const col = (name, data_type, extra = {}) => ({ name, data_type, is_nullable: !extra.pk, column_default: null, is_primary_key: !!extra.pk, extra: null, comment: extra.comment ?? null });
const COLUMNS = {
  orders: [col("id", "INTEGER", { pk: true, comment: "order id" }), col("customer_id", "INTEGER"), col("total amount", "decimal(10,2)")],
  customers: [col("id", "INTEGER", { pk: true }), col("name", "TEXT")],
  v_orders: [col("id", "INTEGER"), col("total", "decimal(10,2)")],
};
const metadataHandlers = {
  check_connection_health: true,
  load_schema_cache: null,
  save_schema_cache: null,
  get_columns: ({ table }) => COLUMNS[table] ?? [col("id", "INTEGER", { pk: true })],
  list_indexes: ({ table }) => (table === "orders" ? [{ name: "PRIMARY", columns: ["id"], is_unique: true, is_primary: true }, { name: "idx_orders_customer", columns: ["customer_id"], is_unique: false, is_primary: false }] : []),
  list_foreign_keys: ({ table }) => (table === "orders" ? [{ name: "fk_orders_customer", column: "customer_id", ref_table: "customers", ref_column: "id" }] : []),
  list_triggers: ({ table }) => (table === "orders" ? [{ name: "trg_orders_audit", event: "INSERT", timing: "AFTER" }] : []),
};
/** list_tables / list_objects over a `{ "<database>/<schema>": [rows] }` map, filtered by objectTypes and paged by limit/offset. */
function listing(rowsByScope, kindOf) {
  return (args) => {
    const rows = rowsByScope[`${args.database ?? ""}/${args.schema ?? ""}`] ?? rowsByScope[`${args.database ?? ""}/`] ?? [];
    const kinds = args.objectTypes;
    const filtered = kinds ? rows.filter((row) => kinds.includes(kindOf(row))) : rows;
    const offset = args.offset ?? 0;
    return args.limit ? filtered.slice(offset, offset + args.limit) : filtered.slice(offset);
  };
}
const tableKind = (row) => (/MATERIALIZED/i.test(row.table_type) ? "MATERIALIZED_VIEW" : /VIEW/i.test(row.table_type) ? "VIEW" : "TABLE");
const objectKind = (row) => row.object_type.toUpperCase().replace(/\s+/g, "_");
const SHOP_TABLES = [{ name: "orders", table_type: "BASE TABLE", comment: "Customer orders" }, { name: "customers", table_type: "BASE TABLE" }, { name: "v_orders", table_type: "VIEW" }];

const STORE_SCENARIOS = [
  {
    name: "sqlite",
    config: { db_type: "sqlite", host: "/tmp/shop.db", port: 0, username: "" },
    backend: { ...metadataHandlers, list_databases: [{ name: "main" }], list_tables: listing({ "main/main": SHOP_TABLES, "main/": SHOP_TABLES }, tableKind), list_objects: [] },
  },
  {
    name: "mysql",
    config: { db_type: "mysql", port: 3306 },
    backend: {
      ...metadataHandlers,
      list_databases: [{ name: "shop" }, { name: "app10" }, { name: "app2" }],
      list_tables: listing({ "shop/": SHOP_TABLES }, tableKind),
      list_objects: listing({ "shop/": [{ name: "p_refresh", object_type: "PROCEDURE" }, { name: "f_total", object_type: "FUNCTION" }, { name: "trg_orders_audit", object_type: "TRIGGER", parent_name: "orders" }, { name: "ev_cleanup", object_type: "EVENT" }] }, objectKind),
    },
  },
  { name: "mysql default database", config: { db_type: "mysql", port: 3306 }, maxDepth: 0, backend: { ...metadataHandlers, list_databases: [{ name: "" }] } },
  { name: "mysql no databases", config: { db_type: "mysql", port: 3306 }, maxDepth: 0, backend: { ...metadataHandlers, list_databases: [] } },
  { name: "mysql visible databases", config: { db_type: "mysql", port: 3306, visible_databases: ["shop"] }, maxDepth: 0, backend: { ...metadataHandlers, list_databases: [{ name: "shop" }, { name: "app" }, { name: "logs" }] } },
  {
    name: "mysql paging",
    config: { db_type: "mysql", port: 3306 },
    pageSize: 3,
    maxDepth: 1,
    backend: { ...metadataHandlers, list_databases: [{ name: "shop" }], list_tables: listing({ "shop/": Array.from({ length: 7 }, (_, i) => ({ name: `t${i + 1}`, table_type: "BASE TABLE" })) }, tableKind), list_objects: [] },
    // [store action, node it runs on, node whose children are recorded]
    extraSteps: [["loadTreeNodeChildren", "c1:shop:__tables", "c1:shop:__tables"], ["loadMoreObjectGroupChildren", "c1:shop:__tables:__load_more:3", "c1:shop:__tables"], ["loadMoreObjectGroupChildren", "c1:shop:__tables:__load_more:6", "c1:shop:__tables"]],
  },
  {
    name: "mysql expand all",
    config: { db_type: "mysql", port: 3306 },
    pageSize: 3,
    maxDepth: 1,
    backend: { ...metadataHandlers, list_databases: [{ name: "shop" }], list_tables: listing({ "shop/": Array.from({ length: 7 }, (_, i) => ({ name: `t${i + 1}`, table_type: "BASE TABLE" })) }, tableKind), list_objects: [] },
    extraSteps: [["loadTreeNodeChildren", "c1:shop:__tables", "c1:shop:__tables"], ["loadAllObjectGroupChildren", "c1:shop:__tables", "c1:shop:__tables"]],
  },
  {
    name: "postgres",
    config: { db_type: "postgres", port: 5432, database: "shop" },
    backend: {
      ...metadataHandlers,
      list_databases: [{ name: "shop" }, { name: "postgres" }],
      list_schema_infos: ({ database }) => (database === "shop" ? [{ name: "public" }, { name: "audit", comment: "audit trail" }] : [{ name: "public" }]),
      list_extensions: [],
      list_tables: listing({ "shop/public": [...SHOP_TABLES, { name: "mv_daily", table_type: "MATERIALIZED VIEW" }] }, tableKind),
      list_objects: listing({ "shop/public": [{ name: "calc", object_type: "FUNCTION", signature: "integer" }, { name: "calc", object_type: "FUNCTION", signature: "text" }, { name: "p_refresh", object_type: "PROCEDURE" }, { name: "orders_id_seq", object_type: "SEQUENCE" }, { name: "mood", object_type: "TYPE", custom_type_kind: "enum", has_members: false }] }, objectKind),
    },
  },
  {
    name: "sqlserver",
    config: { db_type: "sqlserver", port: 1433, database: "shop" },
    backend: {
      ...metadataHandlers,
      list_databases: [{ name: "shop" }, { name: "master" }],
      list_sqlserver_linked_servers: [],
      list_schemas: ({ database }) => (database === "shop" ? ["dbo", "sales"] : ["dbo"]),
      list_tables: listing({ "shop/dbo": SHOP_TABLES }, tableKind),
      list_objects: listing({ "shop/dbo": [{ name: "usp_refresh", object_type: "PROCEDURE" }, { name: "fn_total", object_type: "FUNCTION" }] }, objectKind),
    },
  },
  {
    name: "oracle",
    config: { db_type: "oracle", port: 1521, username: "HR" },
    backend: {
      ...metadataHandlers,
      list_schemas: ["HR", "SYSTEM"],
      list_tables: listing({ "HR/HR": [{ name: "EMPLOYEES", table_type: "TABLE", comment: "staff" }, { name: "EMP_V", table_type: "VIEW" }] }, tableKind),
      list_objects: listing({ "HR/HR": [{ name: "PKG_PAY", object_type: "PACKAGE" }, { name: "PKG_PAY", object_type: "PACKAGE BODY" }, { name: "EMP_SYN", object_type: "SYNONYM" }, { name: "EMP_SEQ", object_type: "SEQUENCE" }] }, objectKind),
    },
  },
];

const load = (path) => import(pathToFileURL(join(src, path)).href);
const json = (value) => (value === undefined ? null : JSON.parse(JSON.stringify(value)));

/** Lucide component export name -> icon file name, from @lucide/vue's ESM export map. */
function lucideExportMap() {
  const index = readFileSync(join(root, "node_modules/@lucide/vue/dist/esm/lucide-vue.mjs"), "utf8");
  const map = new Map();
  for (const [, names, file] of index.matchAll(/export \{([^}]*)\} from '\.\/icons\/([a-z0-9-]+)\.mjs';/g)) {
    for (const [, name] of names.matchAll(/default as (\w+)/g)) map.set(name, file);
  }
  if (map.size < 1000) throw new Error(`@lucide/vue export map: expected the icon exports, found ${map.size}`);
  return map;
}

/** Local name -> Lucide file name for every `import {…} from "@lucide/vue"` in a file. */
function lucideImports(file, exportMap) {
  const text = readFileSync(file, "utf8");
  const out = {};
  const blocks = [...text.matchAll(/import\s*\{([^}]*)\}\s*from\s*"@lucide\/vue"/g)];
  if (!blocks.length) throw new Error(`${file}: no @lucide/vue import`);
  for (const [, body] of blocks) {
    for (const part of body.split(",").map((p) => p.trim()).filter(Boolean)) {
      const [imported, local = imported] = part.split(/\s+as\s+/).map((p) => p.trim());
      const icon = exportMap.get(imported);
      if (!icon) throw new Error(`${file}: ${imported} is not a @lucide/vue export`);
      out[local] = icon;
    }
  }
  return out;
}

// ---------- Tailwind palette (oklch -> sRGB bytes) ----------
/** P2.3 Task 1 Mirrors list, P2.4 Task 5 extension, and every hue the icon table uses. */
const PALETTE_COLORS = [
  "amber-500", "yellow-500", "green-400", "green-500", "purple-500", "indigo-500", "orange-300", "orange-400",
  "blue-300", "blue-400", "blue-500", "emerald-500", "sky-500", "cyan-400", "cyan-500", "violet-400", "violet-500",
  // P2.4 Task 5 (editor toolbar)
  "emerald-200", "emerald-300", "emerald-600", "emerald-700", "emerald-800",
  "red-200", "red-300", "red-500", "red-600", "red-700", "red-800",
  "sky-200", "sky-300", "sky-600", "sky-700",
  "violet-200", "violet-300", "violet-600", "violet-700",
  "amber-200", "amber-300", "amber-600", "amber-700", "amber-800",
  "blue-200", "blue-600", "blue-700",
  "cyan-200", "cyan-300", "cyan-600", "cyan-700",
  "teal-200", "teal-300", "teal-500", "teal-600", "teal-700",
  "orange-100", "orange-200", "orange-500", "orange-600", "orange-700", "orange-900",
  "green-100", "green-200", "green-300", "green-600", "green-700", "green-900",
];

function oklchToSrgb(l, c, h) {
  const a = c * Math.cos((h * Math.PI) / 180);
  const b = c * Math.sin((h * Math.PI) / 180);
  const l_ = (l + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m_ = (l - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s_ = (l - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const lin = [
    4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_,
    -1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_,
    -0.0041960863 * l_ - 0.7034186147 * m_ + 1.707614701 * s_,
  ];
  return lin.map((v) => {
    const x = Math.min(1, Math.max(0, v));
    const g = x <= 0.0031308 ? 12.92 * x : 1.055 * x ** (1 / 2.4) - 0.055;
    return Math.round(g * 255);
  });
}

function tailwindPalette(names) {
  const theme = readFileSync(join(root, "node_modules/tailwindcss/theme.css"), "utf8");
  return names.map((name) => {
    const m = theme.match(new RegExp(`--color-${name}:\\s*oklch\\(([\\d.]+)%\\s+([\\d.]+)\\s+([\\d.]+)\\);`));
    if (!m) throw new Error(`tailwindcss/theme.css: no oklch --color-${name}`);
    return { name, oklch: `oklch(${m[1]}% ${m[2]} ${m[3]})`, rgb: oklchToSrgb(Number(m[1]) / 100, Number(m[2]), Number(m[3])) };
  });
}

// ---------- tree helpers ----------
/** Output projection: the fields the Rust replay compares, recursively. */
function project(node) {
  const out = { id: node.id, label: node.label, type: node.type };
  if (node.isExpanded !== undefined) out.isExpanded = node.isExpanded;
  if (node.children) out.children = node.children.map(project);
  return out;
}

const node = (id, type, extra = {}) => ({ id, label: extra.label ?? id.split(":").pop(), type, connectionId: "c1", isExpanded: false, children: [], ...extra });

export async function buildFixture() {
  const manifestModule = await load("lib/database/databaseDriverManifest.ts");
  const objectCaps = await load("lib/database/databaseObjectCapabilities.ts");
  const tableTree = await load("lib/table/tableTree.ts");
  const tableMeta = await load("lib/table/tableMetadataCapabilities.ts");
  const featureSupport = await load("lib/database/databaseFeatureSupport.ts");
  const jdbcDialect = await load("lib/database/jdbcDialect.ts");
  const capabilitySets = await load("lib/database/databaseCapabilitySets.ts");
  const userAdmin = await load("lib/database/databaseUserAdmin.ts");
  const databaseTree = await load("lib/database/databaseTree.ts");
  const sqlServerTree = await load("lib/database/sqlServerTree.ts");
  const itemLayout = await load("lib/sidebar/sidebarTreeItemLayout.ts");
  const layoutLib = await load("lib/sidebar/sidebarLayout.ts");
  const pins = await load("lib/app/pinnedItems.ts");
  const ordering = await load("lib/sidebar/sidebarNodeOrdering.ts");
  const connectionSort = await load("lib/sidebar/connectionListSort.ts");
  const flatTree = await load("composables/useFlatTree.ts");
  const cache = await load("lib/metadata/schemaTreeCache.ts");
  const search = await load("lib/sidebar/sidebarSearch.ts");
  const searchPattern = await load("lib/common/searchPattern.ts");
  const searchTree = await load("lib/sidebar/sidebarSearchTree.ts");
  const click = await load("lib/sidebar/treeNodeClick.ts");
  const arrow = await load("lib/sidebar/sidebarTreeArrowNavigation.ts");
  const typeSearch = await load("lib/sidebar/sidebarTypeSearch.ts");
  const deleteShortcut = await load("lib/sidebar/sidebarTreeDeleteShortcut.ts");
  const xugu = await load("lib/sidebar/xuguPublicSynonyms.ts");
  const { CONNECTION_PICKER_OPTIONS, CONNECTION_PROFILES } = await load("types/generated/connectionProfiles.ts");
  const { filterLiteConnectionOptions } = await load("lib/connection/liteConnectionOptions.ts");

  const manifestTypes = manifestModule.manifestDatabaseTypes();
  const liteTypes = [...new Set(filterLiteConnectionOptions(CONNECTION_PICKER_OPTIONS).map((o) => CONNECTION_PROFILES[o.value].type))];
  const config = (dbType, extra = {}) => ({ id: "c1", name: "Conn", db_type: dbType, host: "db.example.com", port: 1, username: "root", password: "", ...extra });

  // Every TreeNodeType, read from the union in types/database.ts.
  const typesSource = readFileSync(join(src, "types/database.ts"), "utf8");
  const union = typesSource.match(/export type TreeNodeType =([^;]*);/);
  if (!union) throw new Error("types/database.ts: TreeNodeType union not found");
  const nodeTypes = [...union[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
  if (nodeTypes.length < 60) throw new Error(`TreeNodeType: expected the full union, found ${nodeTypes.length}`);

  // ---------- tables (Rust) ----------
  const ALL_KINDS = ["TABLE", "VIEW", "MATERIALIZED_VIEW", "PROCEDURE", "FUNCTION", "TRIGGER", "EVENT", "SEQUENCE", "SYNONYM", "JOB", "PACKAGE", "PACKAGE_BODY", "TYPE", "TYPE_BODY"];
  const regular = tableTree.buildObjectGroupPlaceholderNodes({ nodeId: "n", connectionId: "c", database: "d", objectTypes: ALL_KINDS });
  const withProfile = tableTree.buildObjectGroupPlaceholderNodes({ nodeId: "n", connectionId: "c", database: "d", objectTypes: ALL_KINDS, groupOverrides: [{ nodeType: "group-dolt-system-tables" }] });
  const folderDefs = withProfile.map((p) => ({
    nodeType: p.type,
    labelKey: p.label,
    idSuffix: p.id.slice("n:".length),
    kinds: tableTree.objectTypesForGroupNode(p.type),
    profileOnly: !regular.some((r) => r.type === p.type),
  }));
  const kindsByType = manifestTypes.map((t) => [t, objectCaps.sidebarObjectKindsForDatabase(t)]);
  const traitSets = Object.fromEntries(
    ["SCHEMA_AWARE_TYPES", "SINGLE_DATABASE_TYPES", "TREE_SCHEMA_TYPES", "DATABASE_OBJECT_TREE_TYPES", "CLEARABLE_QUERY_SCHEMA_TYPES", "DATABASE_SCHEMA_QUALIFIED_TYPES", "DIAGRAM_SQL_TYPES"].map((name) => [name, [...capabilitySets[name]]]),
  );
  const connectionRootSchemaTypes = manifestTypes.filter((t) => jdbcDialect.connectionUsesConnectionRootSchemaMode({ db_type: t }));
  const META_FIELDS = ["columns", "indexes", "foreignKeys", "constraints", "triggers", "ddl"];
  const metadataCaps = manifestTypes.map((t) => [t, META_FIELDS.map((f) => tableMeta.getTableMetadataCapabilities(t)[f])]);
  const defaultMetadataCaps = META_FIELDS.map((f) => tableMeta.getTableMetadataCapabilities(undefined)[f]);
  const userAdminTypes = manifestTypes.filter((t) => userAdmin.connectionSupportsDatabaseUserAdmin(config(t)));
  const leafTypes = nodeTypes.filter((t) => !itemLayout.canTreeNodeExpand(t));
  const pinnableTypes = nodeTypes.filter((t) => itemLayout.canTreeNodePin(t));

  // ---------- folders ----------
  const folders = [...liteTypes, null].map((dbType) => {
    const kinds = objectCaps.sidebarObjectKindsForDatabase(dbType ?? undefined);
    const conn = dbType ? config(dbType) : undefined;
    return {
      dbType,
      kinds,
      placeholders: tableTree.buildObjectGroupPlaceholderNodes({ nodeId: "c1:db", connectionId: "c1", database: "db", schema: dbType && featureSupport.usesTreeSchemaMode(dbType) ? "public" : undefined, objectTypes: kinds }),
      usesTreeSchemaMode: featureSupport.usesTreeSchemaMode(dbType ?? undefined),
      usesDatabaseObjectTreeMode: jdbcDialect.connectionUsesDatabaseObjectTreeMode(conn),
      usesConnectionRootSchemas: jdbcDialect.connectionUsesConnectionRootSchemaMode(conn),
      isSchemaAware: featureSupport.isSchemaAware(dbType ?? undefined),
      isSingleDatabase: featureSupport.isSingleDatabase(dbType ?? undefined),
      tableMetadataCapabilities: tableMeta.getTableMetadataCapabilities(dbType ?? undefined),
      supportsUserAdmin: userAdmin.connectionSupportsDatabaseUserAdmin(conn),
    };
  });

  // ---------- databaseNodes ----------
  const DB_LISTS = [[], [{ name: "main" }], [{ name: "db10" }, { name: "db2" }, { name: "Alpha" }]];
  const databaseNodes = [];
  for (const dbType of ["sqlite", "mysql", "postgres", "sqlserver", "oracle", "clickhouse"]) {
    for (const databases of [...DB_LISTS, ...(dbType === "mysql" ? [[{ name: "" }], [{ name: " " }, { name: "app" }]] : [])]) {
      const includeDefaultWhenEmpty = featureSupport.usesTreeSchemaMode(dbType) || databaseTree.shouldIncludeDefaultDatabaseNode(config(dbType), databases);
      databaseNodes.push({ fn: "buildDatabaseTreeNodes", dbType, databases, includeDefaultWhenEmpty, output: json(databaseTree.buildDatabaseTreeNodes("c1", databases, { includeDefaultWhenEmpty })) });
    }
  }
  for (const schemas of [[], ["dbo"], ["sys", "dbo", "App", "app10", "app2"]]) {
    databaseNodes.push({ fn: "buildSqlServerDatabaseTreeNodes", dbType: "sqlserver", database: "master", schemas, output: json(sqlServerTree.buildSqlServerDatabaseTreeNodes("c1", "master", schemas)) });
  }

  // ---------- tableNodes ----------
  const tableNodes = [];
  const tableCases = [
    ["mixed types", { nodeId: "c1:db:__tables", connectionId: "c1", database: "db", tables: [{ name: "t2", table_type: "BASE TABLE" }, { name: "t10", table_type: "BASE TABLE", comment: "ten" }, { name: "T1", table_type: "TABLE" }, { name: "v1", table_type: "VIEW" }, { name: "mv1", table_type: "MATERIALIZED VIEW" }, { name: "sv", table_type: "SYSTEM VIEW" }] }],
    ["trim and blanks", { nodeId: "c1:db:__tables", connectionId: "c1", database: "db", tables: [{ name: "  spaced  ", table_type: "BASE TABLE" }, { name: "   ", table_type: "BASE TABLE" }, { name: "", table_type: "VIEW" }] }],
    ["schema and catalog", { nodeId: "c1:db:public:__tables", connectionId: "c1", database: "db", schema: "public", catalog: "cat", tables: [{ name: "orders", table_type: "BASE TABLE", comment: null }, { name: "Orders", table_type: "BASE TABLE" }] }],
    ["partitions", { nodeId: "c1:db:public:__tables", connectionId: "c1", database: "db", schema: "public", tables: [{ name: "events", table_type: "BASE TABLE" }, { name: "events_2024", table_type: "BASE TABLE", parent_name: "events" }, { name: "events_2025", table_type: "BASE TABLE", parent_name: "EVENTS", parent_schema: "public" }, { name: "orphan_part", table_type: "BASE TABLE", parent_name: "missing" }] }],
    ["super table", { nodeId: "c1:db:__tables", connectionId: "c1", database: "db", tables: [{ name: "meters", table_type: "STABLE" }, { name: "d1001", table_type: "BASE TABLE", parent_name: "meters" }, { name: "d1002", table_type: "BASE TABLE", parent_name: "meters" }] }],
    ["prefix priority and numbers", { nodeId: "c1:db:__tables", connectionId: "c1", database: "db", tables: ["sys_user_role", "user", "sys_user", "user_role", "a10", "a2", "a1", "B", "b", "éclair", "eclair"].map((name) => ({ name, table_type: "BASE TABLE" })) }],
  ];
  for (const [name, input] of tableCases) tableNodes.push({ fn: "buildTableTreeNodes", name, input, output: json(tableTree.buildTableTreeNodes(input)) });
  const objectCases = [
    ["mysql routines", "mysql", undefined, [
      { name: "p2", object_type: "PROCEDURE" }, { name: "p10", object_type: "PROCEDURE" }, { name: "f1", object_type: "FUNCTION", comment: "fn" },
      { name: "trg", object_type: "TRIGGER", parent_name: "orders" }, { name: "ev", object_type: "EVENT" }, { name: "t1", object_type: "TABLE" }, { name: "v1", object_type: "VIEW" }, { name: "p2", object_type: "PROCEDURE" },
    ]],
    ["postgres signatures and types", "postgres", "public", [
      { name: "calc", object_type: "FUNCTION", signature: "integer", schema: "public" }, { name: "calc", object_type: "FUNCTION", signature: "text", schema: "public" },
      { name: "seq1", object_type: "SEQUENCE" }, { name: "mood", object_type: "TYPE", custom_type_kind: "enum", has_members: false }, { name: "mv", object_type: "MATERIALIZED_VIEW" },
      { name: "broken", object_type: "PROCEDURE", valid: false }, { name: "audit", object_type: "TRIGGER", parent_name: "orders", parent_schema: "public", trigger: { timing: "BEFORE", event: "INSERT" } },
    ]],
    ["oracle packages and synonyms", "oracle", "HR", [
      { name: "PKG", object_type: "PACKAGE" }, { name: "PKG", object_type: "PACKAGE BODY", valid: false }, { name: "SYN", object_type: "SYNONYM" }, { name: "JOB1", object_type: "JOB" }, { name: "EMP", object_type: "TABLE", comment: "employees" },
    ]],
  ];
  for (const [name, databaseType, schema, objects] of objectCases) {
    const input = { nodeId: schema ? `c1:db:${schema}` : "c1:db", connectionId: "c1", database: "db", schema, objects, databaseType };
    tableNodes.push({ fn: "buildGroupedObjectTreeNodes", name, input, output: json(tableTree.buildGroupedObjectTreeNodes(input)) });
    tableNodes.push({ fn: "buildGroupedObjectTreeNodes", name: `${name} (procedures only)`, input: { ...input, groupNodeType: "group-procedures" }, output: json(tableTree.buildGroupedObjectTreeNodes({ ...input, groupNodeType: "group-procedures" })) });
  }
  for (const value of ["BASE TABLE", "table", "VIEW", "SYSTEM VIEW", "MATERIALIZED VIEW", "materialized-view", "PROCEDURE", "PROC", "FUNCTION", "TRIGGER", "EVENT", "SEQUENCE", "SYNONYM", "JOB", "PACKAGE", "PACKAGE BODY", "TYPE", "TYPE BODY", "STABLE", "external", ""]) {
    tableNodes.push({ fn: "normalizeSidebarObjectKind", input: value, output: objectCaps.normalizeSidebarObjectKind(value) });
  }

  // ---------- tableChildGroups (the real connection store) ----------
  fake.serve({});
  const { createPinia, setActivePinia } = await import("pinia");
  const { useConnectionStore } = await load("stores/connectionStore.ts");
  const tableChildGroups = [];
  for (const dbType of ["mysql", "postgres", "sqlserver", "sqlite", "oracle"]) {
    const schema = dbType === "postgres" ? "public" : dbType === "sqlserver" ? "dbo" : dbType === "oracle" ? "HR" : undefined;
    for (const [kind, extra] of [["table", {}], ["view", {}], ["materialized_view", {}], ["table", { partitioned: true }]]) {
      if (kind === "materialized_view" && !objectCaps.sidebarObjectKindsForDatabase(dbType).includes("MATERIALIZED_VIEW")) continue;
      if (extra.partitioned && dbType !== "postgres" && dbType !== "mysql") continue;
      // A fresh store per case, so no load marker or cache carries over.
      const pinia = createPinia();
      setActivePinia(pinia);
      const store = useConnectionStore(pinia);
      store.connections.splice(0, store.connections.length, config(dbType));
      store.connectedIds.add("c1");
      const parentId = schema ? `c1:db:${schema}:__tables` : "c1:db:__tables";
      const partitioned = () => tableTree.buildTableTreeNodes({ nodeId: parentId, connectionId: "c1", database: "db", schema, tables: [{ name: "events", table_type: "BASE TABLE" }, { name: "events_p1", table_type: "BASE TABLE", parent_name: "events" }] })[0];
      const target = extra.partitioned ? partitioned() : { id: `${parentId}:obj`, label: "obj", type: kind, connectionId: "c1", database: "db", schema, isExpanded: false, children: [] };
      store.treeNodes.splice(0, store.treeNodes.length, { id: "c1", label: "Conn", type: "connection", connectionId: "c1", isExpanded: true, children: [{ id: parentId, label: "tree.tables", type: "group-tables", connectionId: "c1", database: "db", schema, isExpanded: true, children: [target] }] });
      const input = json(target);
      await store.loadTableGroups("c1", "db", target.label, schema, target.id);
      const loaded = store.treeNodes[0].children[0].children[0];
      tableChildGroups.push({ dbType, node: input, isExpanded: loaded.isExpanded, output: json(loaded.children) });
    }
  }
  fake.assertNoUnknown("tableChildGroups");

  // ---------- storeLoads (the real connection store over the fake backend) ----------
  const storeLoads = [];
  for (const scenario of STORE_SCENARIOS) {
    const pinia = createPinia();
    setActivePinia(pinia);
    const store = useConnectionStore(pinia);
    if (scenario.pageSize) (await load("stores/settingsStore.ts")).useSettingsStore(pinia).desktopSettings.sidebar_table_page_size = scenario.pageSize;
    const conn = { id: "c1", name: "Conn", host: "db.example.com", port: 1, username: "root", password: "", ...scenario.config };
    store.connections.splice(0, store.connections.length, conn);
    store.connectedIds.add("c1");
    store.treeNodes.splice(0, store.treeNodes.length, { id: "c1", label: "Conn", type: "connection", connectionId: "c1", isExpanded: false, children: [] });
    fake.serve(scenario.backend);
    fake.takeCalls();
    const steps = [];
    const record = async (action, nodeId, run, targetId = nodeId) => {
      await withFixedClock(NOW, async () => {
        await quietly(async () => {
          await run(findTreeNode(store.treeNodes, targetId));
          for (let i = 0; i < 5; i++) await new Promise((r) => setTimeout(r, 0));
        });
      });
      const live = findTreeNode(store.treeNodes, nodeId);
      steps.push({ action, ...(targetId === nodeId ? {} : { targetId }), nodeId, nodeType: live.type, isExpanded: live.isExpanded ?? null, invokes: fake.takeCalls(), children: json(live.children ?? null) });
      return live;
    };
    const queue = [["c1", 0]];
    while (queue.length) {
      const [id, depth] = queue.shift();
      const current = findTreeNode(store.treeNodes, id);
      if (!itemLayout.canTreeNodeExpand(current.type) || depth > (scenario.maxDepth ?? 6) || current.type === "saved-sql-root" || (current.type === "type" && current.hasMembers !== true)) continue;
      const live = await record("loadTreeNodeChildren", id, (n) => store.loadTreeNodeChildren(n));
      for (const child of live.children ?? []) queue.push([child.id, depth + 1]);
    }
    for (const [action, targetId, nodeId] of scenario.extraSteps ?? []) {
      await record(action, nodeId, (n) => store[action](n), targetId);

    }
    fake.assertNoUnknown(`storeLoads ${scenario.name}`);
    storeLoads.push({ name: scenario.name, config: conn, pageSize: scenario.pageSize ?? null, steps });
  }

  // ---------- ordering ----------
  const orderingCases = [];
  const kids = (...specs) => specs.map(([label, type, children]) => ({ id: `x:${label}`, label, type, ...(children ? { children } : {}) }));
  for (const [parentType, dbType, children] of [
    ["connection", "mysql", kids(["db10", "database"], ["db2", "database"], ["Äpple", "database"], ["apple", "database"], ["_x", "database"], ["DB1", "database"])],
    ["connection", "mysql", kids(["user-admin", "user-admin"], ["zeta", "database"], ["saved", "saved-sql-root"], ["alpha", "database"])],
    ["connection", "postgres", kids(["public", "schema"], ["app", "schema"], ["Accounting", "schema"])],
    ["connection", "sqlserver", kids(["master", "database"], ["linked", "linked-server-root"], ["app", "database"])],
    ["connection", "duckdb", kids(["z", "database"], ["main", "schema"], ["a", "database"], ["other", "load-more"], ["b", "schema"])],
    ["connection", "mongodb", kids(["sys", "meilisearch-system"], ["b", "mongo-db"], ["a", "mongo-db"])],
    ["database", "sqlserver", kids(["sys", "schema"], ["__tables", "group-tables"], ["dbo", "schema"], ["__views", "group-views"])],
    ["database", "postgres", kids(["public", "schema"], ["audit", "schema"], ["Billing", "schema"])],
    ["database", "mysql", kids(["tree.tables", "group-tables"], ["tree.views", "group-views"])],
    ["group-tables", "mysql", kids(["t2", "table"], ["t10", "table"], ["t1", "table"])],
    ["connection", "postgres", kids(["db", "database", kids(["z", "schema"], ["a", "schema"])], ["b", "database"])],
    ["mongo-db", "mongodb", kids(["c2", "mongo-collection"], ["fs", "mongo-gridfs"], ["c1", "mongo-collection"])],
  ]) {
    orderingCases.push({ fn: "sortSidebarTreeChildrenForParent", parentType, dbType, children, output: ordering.sortSidebarTreeChildrenForParent({ type: parentType }, children, dbType).map(project) });
  }
  const NAME_PAIRS = [["t2", "T10"], ["a", "A"], ["é", "e"], ["eclair", "éclair"], ["db2", "db10"], ["a1b2", "a1b10"], ["abc", "abd"], ["_x", "a"], ["Z", "a"], ["0", "a"], ["a b", "a_b"], ["x01", "x1"], ["中文", "abc"], ["", "a"]];
  for (const [left, right] of NAME_PAIRS) orderingCases.push({ fn: "compareSidebarNames", left, right, output: Math.sign(databaseTree.compareSidebarNames(left, right)) });
  const connectionTree = [
    { id: "c3", label: "zeta", type: "connection", children: [] },
    { id: "g1", label: "Group", type: "connection-group", children: [{ id: "c4", label: "b10", type: "connection", children: [] }, { id: "g2", label: "Inner", type: "connection-group", children: [{ id: "c6", label: "y", type: "connection", children: [] }, { id: "c7", label: "x", type: "connection", children: [] }] }, { id: "c5", label: "b2", type: "connection", children: [] }] },
    { id: "c1", label: "Alpha", type: "connection", children: [] },
    { id: "c2", label: "alpha", type: "connection", children: [] },
  ];
  for (const mode of ["manual", "asc", "desc"]) orderingCases.push({ fn: "sortConnectionListForDisplay", mode, nodes: connectionTree, output: connectionSort.sortConnectionListForDisplay(connectionTree, mode).map(project) });

  // ---------- flatten ----------
  const flatTreeInput = [
    { id: "g1", label: "G", type: "connection-group", isExpanded: true, children: [{ id: "c1", label: "C1", type: "connection", isExpanded: true, children: [{ id: "c1:db", label: "db", type: "database", isExpanded: true, children: [{ id: "c1:db:__tables", label: "tree.tables", type: "group-tables", isExpanded: false, children: [{ id: "c1:db:__tables:t1", label: "t1", type: "table", children: [] }] }, { id: "c1:db:__views", label: "tree.views", type: "group-views", isExpanded: true, children: [] }] }] }] },
    { id: "c2", label: "C2", type: "connection", isExpanded: false, children: [{ id: "c2:x", label: "x", type: "database", children: [] }] },
    { id: "c3", label: "C3", type: "connection", isExpanded: true },
    { id: "g2", label: "G2", type: "connection-group", isExpanded: true, children: [{ id: "c4", label: "C4", type: "connection", isExpanded: true, children: [{ id: "c4:db", label: "db", type: "database", isExpanded: true, children: [{ id: "c4:db:t", label: "t", type: "table", isExpanded: true, children: [{ id: "c4:db:t:__columns", label: "tree.columns", type: "group-columns", children: [] }] }] }] }] },
  ];
  const flatten = [
    { name: "nested", tree: flatTreeInput, output: flatTree.flattenTree(flatTreeInput).map((r) => ({ id: r.id, depth: r.depth })) },
    { name: "empty", tree: [], output: [] },
  ];

  // ---------- layoutOps ----------
  const baseLayout = () => ({
    groups: [{ id: "g1", name: "Prod", collapsed: false }, { id: "g2", name: "Staging", collapsed: true }, { id: "g3", name: "Nested", collapsed: false }],
    order: [
      { type: "group", id: "g1", children: [{ type: "connection", id: "c1" }, { type: "group", id: "g3", children: [{ type: "connection", id: "c2" }] }] },
      { type: "connection", id: "c3" },
      { type: "group", id: "g2", children: [{ type: "connection", id: "c4" }] },
      { type: "connection", id: "c5" },
    ],
  });
  const legacyLayout = () => ({ groups: [{ id: "g1", name: "Prod", collapsed: false }], order: [{ type: "group", id: "g1", connectionIds: ["c1", "c2"] }, { type: "connection", id: "c3" }] });
  const unknownGroupLayout = () => ({ groups: [{ id: "g1", name: "Prod", collapsed: false }, { id: "gUnused", name: "Unused", collapsed: false }], order: [{ type: "group", id: "g1", children: [{ type: "connection", id: "c1" }] }, { type: "group", id: "gX", children: [{ type: "connection", id: "c4" }] }, { type: "connection", id: "c1" }, { type: "connection", id: "gone" }] });
  const layoutOps = [];
  const op = (name, layout, args, fn) => {
    resetUuid();
    layoutOps.push({ op: name, layout: json(layout), args: json(args), output: json(fn(structuredClone(layout))) });
  };
  const ids5 = ["c1", "c2", "c3", "c4", "c5"];
  op("reconcileLayout", null, { connectionIds: ids5 }, () => layoutLib.reconcileLayout(ids5, null));
  op("reconcileLayout", baseLayout(), { connectionIds: ["c6", "c1", "c2", "c3", "c4"] }, (l) => layoutLib.reconcileLayout(["c6", "c1", "c2", "c3", "c4"], l));
  op("reconcileLayout", baseLayout(), { connectionIds: ["c1", "c3", "c5", "c7", "c8"] }, (l) => layoutLib.reconcileLayout(["c1", "c3", "c5", "c7", "c8"], l));
  op("reconcileLayout", legacyLayout(), { connectionIds: ["c1", "c2", "c3"] }, (l) => layoutLib.reconcileLayout(["c1", "c2", "c3"], l));
  op("reconcileLayout", unknownGroupLayout(), { connectionIds: ["c1", "c4"] }, (l) => layoutLib.reconcileLayout(["c1", "c4"], l));
  op("reconcileLayout", { groups: [], order: [] }, { connectionIds: [] }, (l) => layoutLib.reconcileLayout([], l));
  for (const [connectionId, groupId] of [["c3", "g2"], ["c1", null], ["c3", "missing"], ["c5", "g3"], ["c2", "g1"], ["c9", "g1"]]) {
    op("moveConnectionToGroup", baseLayout(), { connectionId, groupId }, (l) => layoutLib.moveConnectionToGroup(l, connectionId, groupId));
  }
  op("moveConnectionToGroup", legacyLayout(), { connectionId: "c3", groupId: "g1" }, (l) => layoutLib.moveConnectionToGroup(l, "c3", "g1"));
  for (const [draggedIds, targetId, position, preserveSameGroupOrder] of [
    [["c5"], "c3", "before", false], [["c5"], "c3", "after", false], [["c3"], "g2", "inside", false], [["c3", "c5"], "c1", "before", false],
    [["g1"], "g3", "inside", false], [["g3"], "c5", "after", false], [["c1"], "g1", "inside", true], [["c1"], "g1", "inside", false],
    [["c3"], "c3", "before", false], [["c3"], "missing", "after", false], [["c4", "c2"], "g2", "inside", true], [["g2"], "g1", "before", false],
  ]) {
    op("reorderEntries", baseLayout(), { draggedIds, targetId, position, preserveSameGroupOrder }, (l) => layoutLib.reorderEntries(l, draggedIds, targetId, position, { preserveSameGroupOrder }));
  }
  for (const parentGroupId of [null, "g3", "g2", "missing"]) op("createGroup", baseLayout(), { name: "New Group", parentGroupId }, (l) => layoutLib.createGroup(l, "New Group", parentGroupId));
  op("createGroup", { groups: [], order: [] }, { name: "First", parentGroupId: null }, (l) => layoutLib.createGroup(l, "First", null));
  op("renameGroup", baseLayout(), { groupId: "g2", name: "QA" }, (l) => layoutLib.renameGroup(l, "g2", "QA"));
  op("renameGroup", baseLayout(), { groupId: "missing", name: "QA" }, (l) => layoutLib.renameGroup(l, "missing", "QA"));
  for (const groupIds of [["g1"], ["g3"], ["g1", "g2"], ["missing"], []]) {
    op("deleteGroups", baseLayout(), { groupIds }, (l) => ({ connectionIds: layoutLib.connectionIdsInGroups(l, groupIds), layout: layoutLib.deleteGroups(l, groupIds) }));
  }
  op("deleteGroups", legacyLayout(), { groupIds: ["g1"] }, (l) => ({ connectionIds: layoutLib.connectionIdsInGroups(l, ["g1"]), layout: layoutLib.deleteGroups(l, ["g1"]) }));
  for (const groupId of ["g1", "g2", "missing"]) op("toggleGroupCollapsed", baseLayout(), { groupId }, (l) => layoutLib.toggleGroupCollapsed(l, groupId));
  op("collapseAllGroups", baseLayout(), {}, (l) => layoutLib.collapseAllGroups(l));
  for (const [connectionId, groupId] of [["c9", null], ["c9", "g2"], ["c9", "missing"], ["c1", "g2"]]) {
    op("appendConnectionToLayout", baseLayout(), { connectionId, groupId }, (l) => layoutLib.appendConnectionToLayout(l, connectionId, groupId));
  }
  op("connectionGroupDestinationRows", baseLayout(), {}, (l) => layoutLib.connectionGroupDestinationRows(l));
  op("connectionGroupDestinationRows", legacyLayout(), {}, (l) => layoutLib.connectionGroupDestinationRows(l));
  const configs = [
    { id: "c1", name: "Prod MySQL", db_type: "mysql", host: "db.example.com", port: 3306, username: "root", password: "", note: "primary" },
    { id: "c2", name: "Nested PG", db_type: "postgres", host: " ", port: 5432, username: "", password: "" },
    { id: "c3", name: "Local", db_type: "sqlite", host: "/tmp/a.db", port: 0, username: "", password: "" },
    { id: "c4", name: "Stage", db_type: "mysql", host: "stage", port: 3306, username: "app", password: "" },
    { id: "c5", name: "Other", db_type: "postgres", host: "h", port: 5432, username: "u", password: "" },
  ];
  for (const pinnedIds of [[], ["c5", "g2"], ["c2", "c1"]]) {
    op("buildTreeNodesFromLayout", baseLayout(), { connections: configs, pinnedIds }, (l) => layoutLib.buildTreeNodesFromLayout(l, configs, new Set(pinnedIds)));
  }
  for (const host of ["db.example.com", "  ", ""]) {
    for (const username of ["root", " "]) op("connectionSidebarSearchAliases", null, { host, username }, () => layoutLib.connectionSidebarSearchAliases({ host, username }));
  }

  // ---------- pins ----------
  const pinsCases = [];
  const pinNodes = [
    { id: "g1", label: "Prod", type: "connection-group" },
    { id: "c1", label: "Conn", type: "connection", connectionId: "c1" },
    { id: "c1:db", label: "db", type: "database", connectionId: "c1", database: "db" },
    { id: "c1:db:public", label: "public", type: "schema", connectionId: "c1", database: "db", schema: "public" },
    { id: "c1:db:public:__tables:orders", label: "orders", type: "table", connectionId: "c1", database: "db", schema: "public" },
    { id: "c1:db:__views:v", label: "v", type: "view", connectionId: "c1", database: "db", objectName: "v real", catalog: "cat" },
    { id: "c1:db:__procedures:p:int", label: "p(int)", type: "procedure", connectionId: "c1", database: "db", objectName: "p", signature: "int" },
    { id: "c1:a:b", label: "名前 ü%/\"", type: "table", connectionId: "c1:a", database: "a:b", tableName: "t:1" },
  ];
  for (const n of pinNodes) pinsCases.push({ fn: "treeNodePinKey", node: n, output: pins.treeNodePinKey(n) });
  const siblings = () => [
    { id: "a", label: "a", type: "database", connectionId: "c1", database: "a", pinned: false },
    { id: "b", label: "b", type: "database", connectionId: "c1", database: "b", pinned: true },
    { id: "c", label: "c", type: "database", connectionId: "c1", database: "c", pinned: false },
    { id: "d", label: "d", type: "database", connectionId: "c1", database: "d", pinned: true },
    { id: "e", label: "e", type: "database", connectionId: "c1", database: "e", pinned: true },
  ];
  const keyOf = (id) => pins.treeNodePinKey(siblings().find((n) => n.id === id));
  for (const order of [[], ["e", "b"], ["d"], ["x", "e"]]) {
    const pinnedOrder = order.map((id) => (id === "x" ? "unknown-key" : keyOf(id)));
    pinsCases.push({ fn: "orderPinnedTreeNodes", nodes: siblings(), pinnedOrder, output: pins.orderPinnedTreeNodes(siblings(), pinnedOrder).map((n) => n.id) });
  }
  for (const [order, dragged, target, position] of [[["a", "b", "c"], "c", "a", "before"], [["a", "b", "c"], "a", "c", "after"], [["a", "b", "c"], "a", "a", "before"], [["a", "b", "c"], "x", "a", "before"], [["a", "a", "b", ""], "b", "a", "before"], [["a", "b", "c"], "b", "c", "after"]]) {
    pinsCases.push({ fn: "reorderPinnedTreeNodeOrder", order, dragged, target, position, output: pins.reorderPinnedTreeNodeOrder(order, dragged, target, position) });
  }

  // ---------- cacheEnvelope ----------

  const cachedChildren = [{ id: "c1:db", label: "db", type: "database", connectionId: "c1", database: "db", isExpanded: true, children: [] }];
  const cacheEnvelope = [
    { fn: "encodeSchemaTreeCache", children: cachedChildren, nowMs: NOW, output: cache.encodeSchemaTreeCache(cachedChildren, NOW) },
    { fn: "encodeSchemaTreeCache", children: [], nowMs: 0, output: cache.encodeSchemaTreeCache([], 0) },
  ];
  const TTL = cache.SCHEMA_TREE_CACHE_TTL_MS;
  const iso = (ms) => new Date(ms).toISOString();
  for (const [name, payload] of [
    ["v3 fresh", { version: 3, cachedAt: iso(NOW - 1000), children: cachedChildren }],
    ["v3 one ms before ttl", { version: 3, cachedAt: iso(NOW - TTL + 1), children: cachedChildren }],
    ["v3 at ttl (stale)", { version: 3, cachedAt: iso(NOW - TTL), children: cachedChildren }],
    ["v2", { version: 2, cachedAt: iso(NOW - 5000), children: cachedChildren }],
    ["v2 future date", { version: 2, cachedAt: iso(NOW + 60000), children: [] }],
    ["bare array (legacy)", cachedChildren],
    ["version 1", { version: 1, cachedAt: iso(NOW), children: cachedChildren }],
    ["version as string", { version: "3", cachedAt: iso(NOW), children: cachedChildren }],
    ["invalid cachedAt", { version: 3, cachedAt: "not a date", children: cachedChildren }],
    ["numeric cachedAt", { version: 3, cachedAt: NOW, children: cachedChildren }],
    ["children not array", { version: 3, cachedAt: iso(NOW), children: {} }],
    ["date-only cachedAt", { version: 3, cachedAt: "2026-11-07", children: [] }],
    ["with table search index", { version: 3, cachedAt: iso(NOW), children: [], tableSearchIndex: { complete: true, indexedAt: iso(NOW), entries: [{ name: "t", tableType: "TABLE", comment: null }] } }],
    ["with invalid table search index", { version: 3, cachedAt: iso(NOW), children: [], tableSearchIndex: { complete: true, indexedAt: iso(NOW), entries: [{ name: 1 }] } }],
    ["null", null],
    ["string", "cached"],
  ]) {
    cacheEnvelope.push({ fn: "decodeSchemaTreeCache", name, payload, nowMs: NOW, output: json(cache.decodeSchemaTreeCache(payload, NOW)) });
  }

  // ---------- search ----------
  const searchCases = [];
  const LABELS = ["orders", "order_items", "del_order", "camelCaseTable", "system_exception_log", "sys_role_data_scope", "user_profile", "Users", "My Table", "a.b-c/d\\e", "客户表", "t10", "XMLHttpRequest"];
  const QUERIES = ["", "orders", "ORD", "item", "delo", "ct", "cct", "exclog", "syslog", "roles", "urf", "o_i", "rs", "/^ord/", "/ORD/", "/ORD/g", "/[/", "/x/z", "/", "tbl", "客户", "xhr", "ab", "e"];
  for (const label of LABELS) for (const query of QUERIES) searchCases.push({ fn: "matchSidebarLabel", label, query, regexMode: false, output: search.matchSidebarLabel(label, query) });
  for (const label of LABELS) for (const query of ["^ord", "[", "/^ORD/", "/^ord/", "  ", "table$", "/ord/y", "/(/", "/abc"]) searchCases.push({ fn: "matchSidebarLabel", label, query, regexMode: true, output: search.matchSidebarLabel(label, query, { regexMode: true }) });
  const describeRegex = (r) => (r ? { source: r.source, flags: r.flags } : null);
  for (const query of ["/^ord/", "/x/gi", "/x/z", "/[/", "/", "//", "/a/v", "plain"]) searchCases.push({ fn: "parseSlashDelimitedRegexQuery", query, output: describeRegex(searchPattern.parseSlashDelimitedRegexQuery(query)) });
  for (const query of ["", "  ", "^ord", " ^ord ", "/^ord/", "/x/g", "/[/", "/abc", "[", "a(b"]) {
    const compiled = searchPattern.compileSearchRegex(query);
    searchCases.push({ fn: "compileSearchRegex", query, output: { regex: describeRegex(compiled.regex), invalid: compiled.invalid } });
  }

  // ---------- searchTree ----------
  const searchRoots = () => [
    {
      id: "g1", label: "Prod", type: "connection-group", isExpanded: true,
      children: [
        {
          id: "c1", label: "Prod MySQL", type: "connection", connectionId: "c1", searchAliases: ["db.example.com", "root"], isExpanded: true,
          children: [
            {
              id: "c1:shop", label: "shop", type: "database", connectionId: "c1", database: "shop", isExpanded: true,
              children: [
                { id: "c1:shop:__tables", label: "tree.tables", type: "group-tables", connectionId: "c1", database: "shop", isExpanded: true, children: [
                  { id: "c1:shop:__tables:orders", label: "orders", type: "table", connectionId: "c1", database: "shop", isExpanded: false, children: [{ id: "c1:shop:__tables:orders:__columns", label: "tree.columns", type: "group-columns", connectionId: "c1", children: [] }] },
                  { id: "c1:shop:__tables:order_items", label: "order_items", type: "table", connectionId: "c1", database: "shop", children: [] },
                  { id: "c1:shop:__tables:customers", label: "customers", type: "table", connectionId: "c1", database: "shop", comment: "buyers", children: [] },
                  { id: "c1:shop:__tables:camelCaseTable", label: "camelCaseTable", type: "table", connectionId: "c1", database: "shop", children: [] },
                ] },
                { id: "c1:shop:__views", label: "tree.views", type: "group-views", connectionId: "c1", database: "shop", isExpanded: false, children: [{ id: "c1:shop:__views:v_orders", label: "v_orders", type: "view", connectionId: "c1", database: "shop", children: [] }] },
                { id: "c1:shop:browser", label: "browser", type: "object-browser", connectionId: "c1", database: "shop", hiddenChildren: [{ id: "c1:shop:__procedures:order_proc", label: "order_proc", type: "procedure", connectionId: "c1", database: "shop" }] },
              ],
            },
            { id: "c1:admin", label: "Users", type: "user-admin", connectionId: "c1" },
          ],
        },
      ],
    },
    { id: "c2", label: "Local SQLite", type: "connection", connectionId: "c2", searchAliases: ["/tmp/local.db"], isExpanded: false, children: [] },
    { id: "c3", label: "Orders Archive", type: "connection", connectionId: "c3", isExpanded: true, children: [{ id: "c3:main", label: "main", type: "database", connectionId: "c3", database: "main", children: [] }, { id: "c3:admin", label: "Users", type: "user-admin", connectionId: "c3" }] },
  ];
  const searchTreeCases = [];
  for (const [query, collapsedIds, searchableNodeTypes, regexMode] of [
    ["", [], undefined, false], ["ord", [], undefined, false], ["ord", ["c1:shop"], undefined, false], ["shop", [], undefined, false], ["buyers", [], undefined, false],
    ["example", [], undefined, false], ["cct", [], undefined, false], ["/^cust/", [], undefined, false], ["/[/", [], undefined, false], ["^order", [], undefined, true],
    ["zzz", [], undefined, false], ["", [], ["table"], false], ["ord", [], ["table"], false], ["ord", [], ["connection", "database"], false], ["users", [], undefined, false],
    ["proc", [], undefined, false], ["orders", ["c3"], undefined, false],
  ]) {
    const types = searchableNodeTypes ? new Set(searchableNodeTypes) : undefined;
    const output = searchTree.filterSidebarTree(searchRoots(), query, new Set(collapsedIds), types, { regexMode });
    searchTreeCases.push({ fn: "filterSidebarTree", query, collapsedIds, searchableNodeTypes: searchableNodeTypes ?? null, regexMode, output: output.map(project) });
  }
  for (const connectedIds of [[], ["c1"], ["c2", "c3"]]) {
    searchTreeCases.push({ fn: "filterSidebarTreeToConnectedConnections", connectedIds, output: searchTree.filterSidebarTreeToConnectedConnections(searchRoots(), new Set(connectedIds)).map(project) });
  }
  for (const [targetNodeId, query] of [["c1:shop:__tables", "shop"], ["c1:shop:__tables", "ord"], ["c1:shop:__tables", ""], ["c1:shop:__views", "prod"], ["missing", "x"]]) {
    searchTreeCases.push({ fn: "resolveSidebarObjectSearchFilter", targetNodeId, query, output: searchTree.resolveSidebarObjectSearchFilter(searchRoots(), targetNodeId, query) });
  }
  for (const [showConnectedOnly, query, scope] of [[false, "", false], [false, " ", false], [false, "x", false], [true, "", false], [false, "", true]]) {
    searchTreeCases.push({ fn: "resolveSidebarFilterGuards", showConnectedOnly, query, hasScopeFilter: scope, output: searchTree.resolveSidebarFilterGuards(showConnectedOnly, query, scope) });
  }

  // ---------- rowAction / doubleClickAction ----------
  const rowAction = [];
  const doubleClickAction = [];
  const TYPE_DB_TYPES = { type: [null, "postgres", "xugu"], "type-body": [null, "xugu"] };
  for (const type of nodeTypes) {
    for (const dbType of TYPE_DB_TYPES[type] ?? [null]) {
      for (const canExpand of [false, true]) {
        for (const activation of ["single", "double"]) {
          for (const browse of [false, true]) {
            for (const objectBrowser of [false, true]) {
              rowAction.push({ type, dbType, canExpand, activation, browse, objectBrowser, output: click.treeNodeRowAction(type, canExpand, activation, dbType ?? undefined, browse, objectBrowser) });
              for (const databaseBrowser of [false, true]) {
                doubleClickAction.push({ type, dbType, canExpand, activation, browse, objectBrowser, databaseBrowser, output: click.treeNodeRowDoubleClickAction(type, objectBrowser, activation, canExpand, dbType ?? undefined, databaseBrowser, browse) });
              }
            }
          }
        }
      }
    }
  }
  const shouldRun = [];
  for (const action of ["toggle", "open-data", "none"]) for (const clickDetail of [0, 1, 2]) for (const allowRepeatedToggle of [false, true]) shouldRun.push({ action, clickDetail, allowRepeatedToggle, output: click.shouldRunTreeNodeRowAction(action, clickDetail, allowRepeatedToggle) });

  // ---------- copyName ----------
  const copyName = [];
  for (const type of nodeTypes) {
    const n = { id: `c1:db:${type}`, label: type === "column" ? "id (INTEGER)" : `${type} name`, type, connectionId: "c1", database: "db", schema: "public", tableName: "t1" };
    copyName.push({ node: n, output: click.copyNameForTreeNode(n), displayPath: click.copyDisplayPathForTreeNode(n, "Conn") });
  }
  for (const n of [
    { id: "a", label: "id (INTEGER)", type: "column", meta: { name: "id" }, connectionId: "c1", database: "db" },
    { id: "b", label: "created at (timestamp with time zone)", type: "column", connectionId: "c1", database: "db" },
    { id: "c", label: "plain", type: "column", connectionId: "c1", database: "db" },
    { id: "d", label: "tree.tables", type: "group-tables", connectionId: "c1", database: "db" },
    { id: "e", label: "tree.tables", type: "group-tables", connectionId: "c1" },
    { id: "f", label: "tree.columns", type: "group-columns", connectionId: "c1", database: "db" },
    { id: "g", label: "t", type: "table", connectionId: "c1", database: " db ", objectName: " obj " },
    { id: "h", label: "t", type: "table", connectionId: "c1", database: "", tableName: "tt" },
    { id: "i", label: "p(int)", type: "procedure", connectionId: "c1", database: "db", objectName: "p" },
    { id: "j", label: "s", type: "schema", connectionId: "c1", database: "db", schema: "s" },
  ]) {
    copyName.push({ node: n, output: click.copyNameForTreeNode(n), displayPath: click.copyDisplayPathForTreeNode(n, "Conn") });
  }
  copyName.push({ node: { id: "k", label: "db", type: "database", database: "db" }, connectionName: "  ", output: click.copyNameForTreeNode({ id: "k", label: "db", type: "database", database: "db" }), displayPath: click.copyDisplayPathForTreeNode({ id: "k", label: "db", type: "database", database: "db" }, "  ") });

  // ---------- arrowNav ----------
  const arrowTree = (dbType) => [
    {
      id: "c1", label: "C1", type: "connection", connectionId: "c1", isExpanded: true,
      children: [
        {
          id: "c1:db", label: "db", type: "database", connectionId: "c1", isExpanded: true,
          children: [
            { id: "c1:db:__tables", label: "tree.tables", type: "group-tables", connectionId: "c1", isExpanded: true, children: [
              { id: "c1:db:__tables:t1", label: "t1", type: "table", connectionId: "c1", isExpanded: false, children: [] },
              { id: "c1:db:__tables:t2", label: "t2", type: "table", connectionId: "c1", isExpanded: true, children: [{ id: "c1:db:__tables:t2:__columns", label: "tree.columns", type: "group-columns", connectionId: "c1", isExpanded: true, children: [{ id: "c1:db:__tables:t2:__columns:id", label: "id (int)", type: "column", connectionId: "c1" }] }] },
            ] },
            { id: "c1:db:__views", label: "tree.views", type: "group-views", connectionId: "c1", isExpanded: true, children: [] },
            { id: "c1:db:__types", label: "tree.types", type: "group-types", connectionId: "c1", isExpanded: true, children: [
              { id: "c1:db:__types:mood", label: "mood", type: "type", connectionId: "c1", hasMembers: false, children: [] },
              { id: "c1:db:__types:addr", label: "addr", type: "type", connectionId: "c1", hasMembers: true },
              { id: "c1:db:__types:obj", label: "obj", type: "type", connectionId: "c1", xuguTypeMembersExpandable: true, children: [] },
            ] },
            { id: "c1:db:__packages", label: "tree.packages", type: "group-packages", connectionId: "c1", isExpanded: true, children: [
              { id: "c1:db:__packages:pkg_loaded", label: "pkg_loaded", type: "package", connectionId: "c1", children: [] },
              { id: "c1:db:__packages:pkg_leaf", label: "pkg_leaf", type: "package", connectionId: "c1" },
            ] },
            { id: "c1:db:__procedures", label: "tree.procedures", type: "group-procedures", connectionId: "c1", isExpanded: false, children: [{ id: "c1:db:__procedures:p", label: "p", type: "procedure", connectionId: "c1" }] },
          ],
        },
      ],
    },
    { id: "c2", label: "C2", type: "connection", connectionId: "c2", isExpanded: false, children: [] },
  ];
  const arrowNav = [];
  for (const dbType of [null, "postgres"]) {
    const tree = arrowTree(dbType);
    const rows = flatTree.flattenTree(tree);
    const cases = [];
    for (const row of rows) {
      for (const key of ["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Enter", "Home"]) {
        cases.push({ row: row.id, key, output: arrow.sidebarTreeArrowAction(rows, row.id, key, { databaseType: dbType ?? undefined }) });
      }
    }
    cases.push({ row: "missing", key: "ArrowDown", output: arrow.sidebarTreeArrowAction(rows, "missing", "ArrowDown") });
    arrowNav.push({ databaseType: dbType, tree, rows: rows.map((r) => ({ id: r.id, depth: r.depth })), cases });
  }
  const expander = [];
  for (const type of nodeTypes) {
    for (const childCount of [undefined, 0, 2]) {
      for (const explicitContainer of [false, true]) expander.push({ type, childCount: childCount ?? null, explicitContainer, output: itemLayout.canTreeNodeShowExpander({ type, childCount, explicitContainer }) });
    }
  }

  // ---------- typeSearch ----------
  const typeSearchCases = [];
  for (const currentQuery of ["", "or", " "]) {
    for (const event of [{ key: "a" }, { key: "A" }, { key: " " }, { key: "Backspace" }, { key: "Enter" }, { key: "ArrowDown" }, { key: "a", ctrlKey: true }, { key: "a", metaKey: true }, { key: "a", altKey: true }, { key: "a", isComposing: true }, { key: "é" }, { key: "_" }, { key: "Dead" }]) {
      typeSearchCases.push({ currentQuery, event, output: typeSearch.sidebarTypeSearchNextQuery(currentQuery, event) });
    }
  }

  // ---------- deleteShortcut ----------
  const deleteShortcutCases = [];
  const activeNodes = [
    { node: { id: "t1", label: "t1", type: "table", connectionId: "h" }, dbType: "hbase" },
    { node: { id: "t1", label: "t1", type: "table", connectionId: "m" }, dbType: "mysql" },
    { node: { id: "c1", label: "c1", type: "connection", connectionId: "c1" }, dbType: "mysql" },
  ];
  for (const event of [{ key: "Delete" }, { key: "Backspace" }, { key: "Delete", metaKey: true }, { key: "Delete", ctrlKey: true }, { key: "Delete", altKey: true }, { key: "Delete", shiftKey: true }, { key: "d" }]) {
    for (const { node: activeNode, dbType } of activeNodes) {
      for (const selectedIds of [[activeNode.id], [activeNode.id, "other"], ["other", "other2"]]) {
        for (const requestResult of [true, false]) {
          const calls = [];
          const flags = { prevented: false, stopped: false };
          const ev = { metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, ...event, preventDefault: () => (flags.prevented = true), stopPropagation: () => (flags.stopped = true) };
          const handled = deleteShortcut.handleSidebarTreeDeleteShortcut(ev, {
            activeNode,
            selectedNodes: selectedIds.map((id) => ({ id, label: id, type: "table" })),
            databaseTypeForNode: () => dbType,
            requestHBaseTableDelete: () => (calls.push("hbase"), requestResult),
            requestDefaultDelete: () => (calls.push("default"), requestResult),
          });
          deleteShortcutCases.push({ event, activeNode, dbType, selectedIds, requestResult, output: { handled, prevented: flags.prevented, stopped: flags.stopped, calls } });
        }
      }
    }
  }

  // ---------- icon table (TI getIconInfo) ----------
  const exportMap = lucideExportMap();
  const tiIcons = lucideImports(TI, exportMap);
  const iconConfigs = { c1: config("postgres"), cx: config("xugu") };
  const {
    texts: { getIconInfo: getIconInfoText },
    fns: { getIconInfo },
  } = evalLocalFunctions(
    scriptOf(TI),
    ["getIconInfo"],
    {
      ...tiIcons,
      connectionStore: { getConfig: (id) => iconConfigs[id] },
      effectiveDatabaseTypeForConnection: jdbcDialect.effectiveDatabaseTypeForConnection,
      isXuguPublicSynonymTreeNode: xugu.isXuguPublicSynonymTreeNode,
      isXuguSchedulerJobTreeNode: xugu.isXuguSchedulerJobTreeNode,
    },
    "TreeItem.vue getIconInfo",
  );
  const iconTable = [];
  for (const type of [...nodeTypes, "unknown-node-type"]) {
    for (const isExpanded of [false, true]) {
      const metas = type === "column" ? [{ is_primary_key: false }, { is_primary_key: true }] : [undefined];
      for (const meta of metas) {
        const info = getIconInfo({ id: "n", label: "n", type, connectionId: "c1", schema: "public", isExpanded, meta });
        iconTable.push({ type, isExpanded, ...(meta ? { isPrimaryKey: meta.is_primary_key } : {}), output: info ? { icon: info.icon, colorClass: info.colorClass } : null });
      }
    }
  }
  for (const schema of ["PUBLIC", "SYSDBA"]) {
    const info = getIconInfo({ id: "n", label: "n", type: "schema", connectionId: "cx", schema, isExpanded: false });
    iconTable.push({ type: "schema", isExpanded: false, dbType: "xugu", schema, output: { icon: info.icon, colorClass: info.colorClass } });
  }

  const ICON_FILES = {
    treeItem: TI,
    runtimeHost: RH,
    connectionTree: join(src, "components/sidebar/ConnectionTree.vue"),
    appSidebar: join(src, "components/layout/AppSidebar.vue"),
    listOptions: join(src, "components/sidebar/SidebarListOptionsIcon.vue"),
    locateButton: join(src, "components/sidebar/SidebarLocateButton.vue"),
    contextMenu: join(src, "components/ui/CustomContextMenu.vue"),
  };
  const icons = Object.fromEntries(
    Object.entries(ICON_FILES).flatMap(([key, file]) => {
      if (!readFileSync(file, "utf8").includes('"@lucide/vue"')) return [];
      return [[key, [...new Set(Object.values(lucideImports(file, exportMap)))].sort()]];
    }),
  );

  // ---------- SFC sources ----------
  const rhScript = scriptOf(RH);
  const RH_MENU_FACTORIES = ["buildConnectionSidebarMenu", "buildDatabaseSidebarMenu", "buildSpecialSidebarMenu", "buildObjectSidebarMenu", "buildObjectGroupSidebarMenu"];
  const sfcSourceHashes = Object.fromEntries(RH_MENU_FACTORIES.map((name) => [name, createHash("sha256").update(extractFunction(rhScript, name, "SidebarTreeRuntimeHost.vue")).digest("hex")]));

  const palette = tailwindPalette([...new Set([...PALETTE_COLORS, ...iconTable.flatMap((c) => (c.output?.colorClass.match(/^text-([a-z]+-\d+)$/) ? [c.output.colorClass.slice(5)] : []))])].sort());

  const fixture = {
    generatedBy: GENERATED_BY,
    nodeTypes,
    liteTypes,
    folders,
    databaseNodes,
    tableNodes,
    tableChildGroups,
    storeLoads,
    ordering: orderingCases,
    flatten,
    layoutOps,
    pins: pinsCases,
    cacheEnvelope,
    search: searchCases,
    searchTree: searchTreeCases,
    rowAction,
    doubleClickAction,
    shouldRunRowAction: shouldRun,
    arrowNav,
    expander,
    copyName,
    typeSearch: typeSearchCases,
    deleteShortcut: deleteShortcutCases,
    iconTable,
    icons,
    sfcSources: { getIconInfo: getIconInfoText },
    sfcSourceHashes,
  };
  const tables = {
    folderDefs,
    kindsByType,
    unknownTypeKinds: objectCaps.sidebarObjectKindsForDatabase("not-a-db-type"),
    noTypeKinds: objectCaps.sidebarObjectKindsForDatabase(undefined),
    traitSets,
    connectionRootSchemaTypes,
    metadataCaps,
    defaultMetadataCaps,
    userAdminTypes,
    leafTypes,
    pinnableTypes,
    iconTable,
    palette,
    indentDefault: itemLayout.SIDEBAR_INDENT_DEFAULT_PX,
    rowHeight: flatTree.SIDEBAR_TREE_ROW_HEIGHT,
    cacheTtlMs: cache.SCHEMA_TREE_CACHE_TTL_MS,
    menuCaps: await buildMenuCaps({ src, manifestTypes }),
  };
  return { fixture, tables };
}

// ---------- tables_generated.rs ----------
const rs = (value) => `"${String(value).replace(/[\\"]/g, (c) => `\\${c}`)}"`;
const rsList = (values) => `&[${values.map(rs).join(", ")}]`;

export function renderTables(t) {
  const lines = ["// @generated by scripts/gpui/sidebar-parity.mjs. Do not edit.", "// Data only (primitive types); sidebar/tables.rs wraps it in typed accessors.", ""];
  const push = (...l) => lines.push(...l);
  push("/// `groupDefs` (lib/table/tableTree.ts), in order: (node type, label key, id suffix, object kinds, profile only).");
  push("pub const FOLDER_DEFS: &[(&str, &str, &str, &[&str], bool)] = &[");
  for (const d of t.folderDefs) push(`    (${rs(d.nodeType)}, ${rs(d.labelKey)}, ${rs(d.idSuffix)}, ${rsList(d.kinds)}, ${d.profileOnly}),`);
  push("];", "");
  push("/// `sidebarObjectKindsForDatabase` for every manifest db type (databaseObjectCapabilities.ts).");
  push("pub const DATABASE_TYPE_OBJECTS: &[(&str, &[&str])] = &[");
  for (const [type, kinds] of t.kindsByType) push(`    (${rs(type)}, ${rsList(kinds)}),`);
  push("];", "");
  push("/// Fallback for a db type missing from the manifest (ROUTINE_OBJECTS).");
  push(`pub const UNKNOWN_TYPE_OBJECTS: &[&str] = ${rsList(t.unknownTypeKinds)};`);
  push("/// Kinds when the connection has no db type (TABLE_VIEW_OBJECTS).");
  push(`pub const NO_TYPE_OBJECTS: &[&str] = ${rsList(t.noTypeKinds)};`, "");
  push("/// Manifest trait sets (lib/database/databaseCapabilitySets.ts): (set name, db types).");
  push("pub const TRAIT_SETS: &[(&str, &[&str])] = &[");
  for (const [name, types] of Object.entries(t.traitSets)) push(`    (${rs(name)}, ${rsList(types)}),`);
  push("];", "");
  push("/// `CONNECTION_ROOT_SCHEMA_TYPES` (jdbcDialect.ts): schemas sit directly under the connection.");
  push(`pub const CONNECTION_ROOT_SCHEMA_TYPES: &[&str] = ${rsList(t.connectionRootSchemaTypes)};`, "");
  push("/// `getTableMetadataCapabilities` per manifest db type: [columns, indexes, foreignKeys, constraints, triggers, ddl].");
  push("pub const TABLE_METADATA_CAPABILITIES: &[(&str, [bool; 6])] = &[");
  for (const [type, caps] of t.metadataCaps) push(`    (${rs(type)}, [${caps.join(", ")}]),`);
  push("];");
  push(`pub const DEFAULT_TABLE_METADATA_CAPABILITIES: [bool; 6] = [${t.defaultMetadataCaps.join(", ")}];`, "");
  push("/// Manifest db types whose minimal config passes `connectionSupportsDatabaseUserAdmin` (databaseUserAdmin.ts:823).");
  push(`pub const USER_ADMIN_TYPES: &[&str] = ${rsList(t.userAdminTypes)};`, "");
  push("/// Node types `canTreeNodeExpand` rejects (sidebarTreeItemLayout.ts leafTypes).");
  push(`pub const LEAF_TYPES: &[&str] = ${rsList(t.leafTypes)};`);
  push("/// Node types `canTreeNodePin` accepts (sidebarTreeItemLayout.ts pinnableTypes).");
  push(`pub const PINNABLE_TYPES: &[&str] = ${rsList(t.pinnableTypes)};`, "");
  push("/// TreeItem.vue `getIconInfo` (TI:237-418): (node type, collapsed icon, expanded icon, colour class).");
  push("/// `column` rows split on the primary-key flag: (\"column\", ...) is a plain column, (\"column:pk\", ...) a key column.");
  push("/// \"*\" is the `default:` arm. `connection` has no row (it renders a DatabaseIcon). Xugu schema variants are not listed.");
  push("pub const ICON_TABLE: &[(&str, &str, &str, &str)] = &[");
  const byType = new Map();
  for (const c of t.iconTable) {
    if (c.dbType || !c.output) continue;
    const key = c.type === "unknown-node-type" ? "*" : c.type === "column" && c.isPrimaryKey ? "column:pk" : c.type;
    const row = byType.get(key) ?? { colorClass: c.output.colorClass };
    row[c.isExpanded ? "open" : "closed"] = c.output.icon;
    if (row.colorClass !== c.output.colorClass) throw new Error(`getIconInfo: ${key} changes colour with isExpanded; extend ICON_TABLE`);
    byType.set(key, row);
  }
  for (const [type, row] of byType) push(`    (${rs(type)}, ${rs(row.closed)}, ${rs(row.open)}, ${rs(row.colorClass)}),`);
  push("];", "");
  push("/// Tailwind v4 palette (node_modules/tailwindcss/theme.css oklch, converted to sRGB with per-channel clipping).");
  push("pub const PALETTE: &[(&str, [u8; 3])] = &[");
  for (const p of t.palette) push(`    (${rs(p.name)}, [${p.rgb.join(", ")}]), // ${p.oklch}`);
  push("];", "");
  push("/// `SIDEBAR_INDENT_DEFAULT_PX` (sidebarTreeItemLayout.ts) and `SIDEBAR_TREE_ROW_HEIGHT` (useFlatTree.ts).");
  push(`pub const SIDEBAR_INDENT_DEFAULT_PX: f32 = ${t.indentDefault}.0;`);
  push(`pub const SIDEBAR_TREE_ROW_HEIGHT_PX: f32 = ${t.rowHeight}.0;`);
  push("/// `SCHEMA_TREE_CACHE_TTL_MS` (lib/metadata/schemaTreeCache.ts).");
  push(`pub const SCHEMA_TREE_CACHE_TTL_MS: u64 = ${t.cacheTtlMs};`, "");
  push(renderMenuCaps(t.menuCaps).trimEnd());
  return `${lines.join("\n")}\n`;
}

const isMain = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const outFlag = process.argv.indexOf("--out");
  const outRoot = outFlag >= 0 ? resolve(process.argv[outFlag + 1]) : root;
  const { fixture, tables } = await buildFixture();
  const files = [
    [join(outRoot, FIXTURE), compactJson(fixture)],
    [join(outRoot, TABLES), renderTables(tables)],
  ];
  if (process.argv.includes("--check")) {
    const stale = files.filter(([path, text]) => !existsSync(path) || readFileSync(path, "utf8") !== text).map(([path]) => path);
    if (stale.length) {
      console.error(`stale or missing:\n  ${stale.join("\n  ")}`);
      console.error("Regenerate: TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/sidebar-parity.mjs");
      process.exit(1);
    }
    console.log("sidebar-parity.json and tables_generated.rs are up to date");
  } else {
    for (const [path, text] of files) {
      mkdirSync(dirname(path), { recursive: true });
      writeFileSync(path, text);
      console.log(`wrote ${path}`);
    }
  }
  // The connection store keeps timers alive; the work is done.
  process.exit(0);
}
