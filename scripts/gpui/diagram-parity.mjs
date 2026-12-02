#!/usr/bin/env node
// Records how Vue's ER-diagram model and storage code behave, as replayable cases for the GPUI port
// (crates/dbx-gpui/tests/diagram_model.rs and diagram_storage.rs; plan
// docs/superpowers/plans/2026-11-23-gpui-p4-5-er-diagram.md Task 1). Paths are relative to apps/desktop/src:
//
// - lib/diagram/erDiagram.ts: `buildDiagramRelationships`, `deduplicateRelationships`,
//   `mergeRelationshipsWithInferred`, `foreignKeySourceCardinality`, `filterDiagramTables`,
//   `layoutDiagramTables`, `buildDiagramJoinSql`.
// - lib/diagram/draft-storage.ts: `loadPersistedPositions` (its `sanitizePositions`) and
//   `hasUsablePersistedPositions`, run over an in-memory localStorage.
// - components/diagram/SchemaDiagramDialog.vue: `effectiveSchemaKey` (a `computed`, so re-stated in
//   `effectiveSchemaKeyOf` and hashed), `isStoredRelationship` and the multi-schema layer-name rewrite
//   (hashed; the Rust side is hand-written against them).
// - `localeCompare`: the sign of `a.localeCompare(b)` for a corpus and the sorted printable ASCII.
//
// Task 2 added `constants`, `router` and `layout` (replayed by tests/diagram_geometry.rs and diagram_layout.rs)
// from diagram-constants.ts, edge-obstacle-router.ts, vue-flow-adapter.ts (`pickHandles`, `isTableCanvasVisible`),
// ltr-auto-layout.ts, size-layer.ts and diagramSvgExport.ts (`buildTableRelationshipPolylines`);
// `RelationshipEdge.vue`'s `buildRoutedPoints` is a re-statement over the real router, hashed in `sourceHashes`.
// Task 7 appends its own section. Everything is JSON-safe.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/diagram-parity.mjs [--check]
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { ROOT, SRC, importVue, installLocalStorage, sfcDeclaration, sfcScript, sha256, writeOrCheck } from "./parity-harness.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/diagram-parity.json");
const SCRIPT = "scripts/gpui/diagram-parity.mjs";

installLocalStorage();
const er = await importVue("lib/diagram/erDiagram.ts");
const ds = await importVue("lib/diagram/draft-storage.ts");
// Task 2 (geometry and layout). `@vue-flow/core` (Position only) and the Pinia `layer-store` import
// fine under Node, so nothing is stubbed: `pickHandles` and `isTableCanvasVisible` never touch the store.
const dc = await importVue("lib/diagram/diagram-constants.ts");
const router = await importVue("lib/diagram/edge-obstacle-router.ts");
const adapter = await importVue("lib/diagram/vue-flow-adapter.ts");
const ltr = await importVue("lib/diagram/ltr-auto-layout.ts");
const sizeLayer = await importVue("lib/diagram/size-layer.ts");
const svgExport = await importVue("lib/export/diagramSvgExport.ts");

// ---------------------------------------------------------------------------------------------
// builders
// ---------------------------------------------------------------------------------------------
const col = (name, o = {}) => ({
  name,
  data_type: o.type ?? "integer",
  is_nullable: o.nullable ?? true,
  column_default: null,
  is_primary_key: o.pk ?? false,
  is_unique: o.unique ?? false,
  extra: null,
  comment: null,
  numeric_precision: null,
  numeric_scale: null,
  character_maximum_length: null,
});
const fk = (name, column, ref_table, ref_column, ref_schema) => {
  const out = { name, column, ref_table, ref_column };
  if (ref_schema !== undefined) out.ref_schema = ref_schema;
  return out;
};
const idx = (name, columns, o = {}) => ({
  name,
  columns,
  is_unique: o.unique ?? false,
  is_primary: o.primary ?? false,
  filter: o.filter ?? null,
  index_type: null,
  included_columns: null,
  comment: null,
});
const table = (name, columns, o = {}) => {
  const t = { name, columns, foreignKeys: o.fks ?? [] };
  if (o.schema !== undefined) t.schema = o.schema;
  if (o.indexes) t.indexes = o.indexes;
  return t;
};
const custom = (sourceTable, sourceColumn, targetTable, targetColumn, o = {}) => ({
  id: o.id ?? "",
  name: o.name ?? `${sourceTable}_${sourceColumn}`,
  sourceTable,
  sourceColumn,
  targetTable,
  targetColumn,
  sourceCardinality: o.source ?? "N",
  targetCardinality: o.target ?? "1",
});
const rel = (id, sourceTable, sourceColumn, targetTable, targetColumn, o = {}) => ({
  id,
  name: o.name ?? id,
  kind: o.kind ?? "foreign-key",
  sourceTable,
  sourceColumn,
  targetTable,
  targetColumn,
  sourceCardinality: o.source ?? "N",
  targetCardinality: o.target ?? "1",
});

/** Vue treats `normalizeCustomDiagramRelationship` as the way an empty id is filled; stored rows always have ids. */
const customList = (list) => list.map((c) => er.normalizeCustomDiagramRelationship(c));

// ---------------------------------------------------------------------------------------------
// relationships
// ---------------------------------------------------------------------------------------------
const BASIC = [
  table("users", [col("id", { pk: true }), col("email", { type: "varchar" })]),
  table("orders", [col("id", { pk: true }), col("user_id")], { fks: [fk("fk_orders_user", "user_id", "users", "id")] }),
  table("order_items", [col("order_id", { pk: true }), col("product_id", { pk: true }), col("qty")], {
    fks: [fk("fk_oi_order", "order_id", "orders", "id"), fk("", "product_id", "products", "id")],
  }),
  table("products", [col("id", { pk: true }), col("name", { type: "text" })]),
  table("profiles", [col("user_id", { unique: true }), col("bio", { type: "text" })], { fks: [fk("fk_profile_user", "user_id", "users", "id")] }),
  table("dangling", [col("id", { pk: true }), col("ghost_id")], { fks: [fk("fk_ghost", "ghost_id", "ghosts", "id")] }),
];

const CARDINALITY = [
  table("users", [col("id", { pk: true })]),
  table("badges", [col("id", { pk: true }), col("user_id")], {
    fks: [fk("fk_badge_user", "user_id", "users", "id")],
    indexes: [idx("uq_badge_user", ["user_id"], { unique: true })],
  }),
  table("filtered", [col("id", { pk: true }), col("user_id")], {
    fks: [fk("fk_filtered_user", "user_id", "users", "id")],
    indexes: [idx("uq_filtered", ["user_id"], { unique: true, filter: "deleted_at IS NULL" })],
  }),
  table("blank_filter", [col("id", { pk: true }), col("user_id")], {
    fks: [fk("fk_blank_user", "user_id", "users", "id")],
    indexes: [idx("uq_blank", ["user_id"], { unique: true, filter: "   " })],
  }),
  table("wider_index", [col("id", { pk: true }), col("user_id"), col("kind")], {
    fks: [fk("fk_wider_user", "user_id", "users", "id")],
    indexes: [idx("uq_wider", ["user_id", "kind"], { unique: true })],
  }),
  table("primary_index", [col("id", { pk: true }), col("user_id")], {
    fks: [fk("fk_primary_user", "user_id", "users", "id")],
    indexes: [idx("pk_idx", ["user_id"], { primary: true })],
  }),
  table("plain_index", [col("id", { pk: true }), col("user_id")], {
    fks: [fk("fk_plain_user", "user_id", "users", "id")],
    indexes: [idx("ix_plain", ["user_id"])],
  }),
  table("join_table", [col("a_id", { pk: true }), col("b_id", { pk: true })], {
    fks: [fk("fk_jt_a", "a_id", "users", "id"), fk("fk_jt_b", "b_id", "users", "id")],
  }),
  table("composite_pk", [col("a_id", { pk: true }), col("b_id", { pk: true })], {
    fks: [fk("fk_composite", "a_id", "users", "id"), fk("fk_composite", "b_id", "users", "id")],
  }),
  table("composite_fk_unique", [col("a_id"), col("b_id")], {
    fks: [fk("fk_cu", "a_id", "users", "id"), fk("fk_cu", "b_id", "users", "id")],
    indexes: [idx("uq_cu", ["a_id", "b_id"], { unique: true })],
  }),
  table("same_name_other_target", [col("a_id"), col("b_id")], {
    fks: [fk("fk_same", "a_id", "users", "id"), fk("fk_same", "b_id", "badges", "id")],
    indexes: [idx("uq_same", ["a_id", "b_id"], { unique: true })],
  }),
  table("unique_column", [col("user_id", { unique: true })], { fks: [fk("", "user_id", "users", "id")] }),
  table("unnamed_composite", [col("a_id"), col("b_id")], {
    fks: [fk("", "a_id", "users", "id"), fk("", "b_id", "users", "id")],
    indexes: [idx("uq_unnamed", ["a_id", "b_id"], { unique: true })],
  }),
];

const MULTI = [
  table("users", [col("id", { pk: true })], { schema: "a" }),
  table("orders", [col("id", { pk: true }), col("user_id")], { schema: "a", fks: [fk("fk_a_orders_user", "user_id", "users", "id")] }),
  table("users", [col("id", { pk: true })], { schema: "b" }),
  table("orders", [col("id", { pk: true }), col("user_id"), col("a_user_id")], {
    schema: "b",
    fks: [fk("fk_b_orders_user", "user_id", "users", "id"), fk("fk_b_orders_a_user", "a_user_id", "users", "id", "a")],
  }),
  table("cross", [col("id", { pk: true }), col("b_user")], { schema: "a", fks: [fk("fk_cross", "b_user", "users", "id", "b")] }),
  table("logs", [col("id", { pk: true }), col("user_id")], { schema: "c", fks: [fk("fk_c_logs", "user_id", "users", "id")] }),
  table("strict", [col("id", { pk: true }), col("x")], { schema: "a", fks: [fk("fk_strict", "x", "orders", "id", "zzz")] }),
  table("bare", [col("id", { pk: true }), col("u")], { fks: [fk("fk_bare_users", "u", "users", "id")] }),
];

const SINGLE_SCHEMA = [
  table("users", [col("id", { pk: true })], { schema: "public" }),
  table("orders", [col("id", { pk: true }), col("user_id")], { schema: "public", fks: [fk("fk_o_u", "user_id", "users", "id")] }),
  table("audit", [col("id", { pk: true }), col("user_id")], { schema: "public", fks: [fk("fk_audit", "user_id", "users", "id", "public")] }),
];

const BARE_FALLBACK = [
  table("users", [col("id", { pk: true })]),
  table("posts", [col("id", { pk: true }), col("author_id")], { fks: [fk("fk_posts_author", "author_id", "users", "id", "other")] }),
  table("comments", [col("id", { pk: true }), col("post_id")], { fks: [fk("fk_comments_post", "post_id", "posts", "id")] }),
];

const CUSTOM_CASES = [
  {
    name: "custom with both ends and columns",
    tables: BASIC,
    multiSchema: false,
    custom: customList([custom("products", "id", "users", "id", { source: "1", target: "N" })]),
  },
  {
    name: "custom with a missing source column",
    tables: BASIC,
    multiSchema: false,
    custom: customList([custom("products", "nope", "users", "id"), custom("products", "id", "users", "id", { id: "keep" })]),
  },
  {
    name: "custom with a missing target column",
    tables: BASIC,
    multiSchema: false,
    custom: customList([custom("products", "id", "users", "nope")]),
  },
  {
    name: "custom with a missing table",
    tables: BASIC,
    multiSchema: false,
    custom: customList([custom("nothing", "id", "users", "id"), custom("products", "id", "nothing", "id")]),
  },
  {
    name: "duplicate custom relationships",
    tables: BASIC,
    multiSchema: false,
    custom: customList([custom("products", "id", "users", "id", { id: "first" }), custom("products", "id", "users", "id", { id: "second", name: "other" })]),
  },
  {
    name: "custom that repeats a foreign key",
    tables: BASIC,
    multiSchema: false,
    custom: customList([custom("orders", "user_id", "users", "id", { id: "dup-of-fk" })]),
  },
  {
    name: "custom by schema.table id in multi-schema",
    tables: MULTI,
    multiSchema: true,
    custom: customList([custom("a.orders", "id", "b.users", "id"), custom("b.orders", "id", "a.users", "id", { id: "x" })]),
  },
  {
    name: "custom by bare name in multi-schema picks the first table",
    tables: MULTI,
    multiSchema: true,
    custom: customList([custom("cross", "id", "orders", "id")]),
  },
  {
    name: "custom by a schema.table id when not multi-schema",
    tables: SINGLE_SCHEMA,
    multiSchema: false,
    custom: customList([custom("public.users", "id", "orders", "id")]),
  },
];

const BUILD_CASES = [
  { name: "basic single schema", tables: BASIC, multiSchema: false, custom: [] },
  { name: "cardinality corpus", tables: CARDINALITY, multiSchema: false, custom: [] },
  { name: "multi-schema", tables: MULTI, multiSchema: true, custom: [] },
  { name: "multi-schema tables read as single schema", tables: MULTI, multiSchema: false, custom: [] },
  { name: "one selected schema", tables: SINGLE_SCHEMA, multiSchema: false, custom: [] },
  { name: "one selected schema, multi flag", tables: SINGLE_SCHEMA, multiSchema: true, custom: [] },
  { name: "bare name fallback", tables: BARE_FALLBACK, multiSchema: false, custom: [] },
  { name: "no tables", tables: [], multiSchema: false, custom: [] },
  ...CUSTOM_CASES,
];

const DEDUPE_CASES = [
  { name: "no duplicates", input: [rel("1", "a", "x", "b", "y"), rel("2", "a", "x", "b", "z")] },
  { name: "same key, different ids keeps the first", input: [rel("1", "a", "x", "b", "y"), rel("2", "a", "x", "b", "y", { kind: "custom" }), rel("3", "a", "x", "b", "y", { kind: "inferred" })] },
  { name: "reverse direction is not a duplicate", input: [rel("1", "a", "x", "b", "y"), rel("2", "b", "y", "a", "x")] },
  { name: "same id, different keys", input: [rel("1", "a", "x", "b", "y"), rel("1", "a", "x", "c", "y")] },
  { name: "empty", input: [] },
];

const MERGE_EXISTING = [rel("fk-1", "orders", "user_id", "users", "id", { name: "fk_orders_user" }), rel("fk-2", "items", "order_id", "orders", "id", { name: "fk_items_order" })];
const MERGE_CASES = [
  { name: "new inferred is appended", existing: MERGE_EXISTING, inferred: [{ id: "inf-1", sourceTable: "a", sourceColumn: "b_id", targetTable: "b", targetColumn: "id" }] },
  { name: "an id already present is skipped", existing: MERGE_EXISTING, inferred: [{ id: "fk-1", sourceTable: "x", sourceColumn: "y", targetTable: "z", targetColumn: "w" }] },
  { name: "repeated inferred id appears once", existing: MERGE_EXISTING, inferred: [{ id: "inf-1", sourceTable: "a", sourceColumn: "b_id", targetTable: "b", targetColumn: "id" }, { id: "inf-1", sourceTable: "c", sourceColumn: "d_id", targetTable: "d", targetColumn: "id" }] },
  { name: "a new id with an existing key is deduplicated", existing: MERGE_EXISTING, inferred: [{ id: "inf-9", sourceTable: "orders", sourceColumn: "user_id", targetTable: "users", targetColumn: "id", confidence: "high", strategy: "name" }] },
  { name: "no existing", existing: [], inferred: [{ id: "inf-1", sourceTable: "a", sourceColumn: "b_id", targetTable: "b", targetColumn: "id" }] },
  { name: "no inferred", existing: MERGE_EXISTING, inferred: [] },
];

function relationshipsFixture() {
  const build = BUILD_CASES.map((c) => ({ ...c, result: er.buildDiagramRelationships(c.tables, c.custom, c.multiSchema) }));
  const cardinality = [];
  for (const c of [{ name: "basic", tables: BASIC }, { name: "cardinality", tables: CARDINALITY }, { name: "multi", tables: MULTI }]) {
    for (const t of c.tables) {
      for (const f of t.foreignKeys) cardinality.push({ name: `${c.name}: ${t.schema ?? ""}.${t.name}.${f.name || "(unnamed)"}.${f.column}`, table: t, fk: f, result: er.foreignKeySourceCardinality(t, f) });
    }
  }
  return {
    build,
    cardinality,
    dedupe: DEDUPE_CASES.map((c) => ({ ...c, result: er.deduplicateRelationships(c.input) })),
    merge: MERGE_CASES.map((c) => ({ ...c, result: er.mergeRelationshipsWithInferred(c.existing, c.inferred) })),
  };
}

// ---------------------------------------------------------------------------------------------
// filter
// ---------------------------------------------------------------------------------------------
const FILTER_TABLES = [
  table("users", [col("id", { pk: true }), col("Email", { type: "VARCHAR(255)" })], { schema: "Public" }),
  table("orders", [col("id", { pk: true }), col("user_id"), col("total", { type: "numeric" })], { schema: "Public", fks: [fk("FK_Orders_User", "user_id", "users", "id")] }),
  table("invoices", [col("id", { pk: true }), col("customer_ref", { type: "uuid" })], { schema: "billing", fks: [fk("fk_inv_cust", "customer_ref", "customers", "cid", "crm")] }),
  table("customers", [col("cid", { pk: true }), col("name", { type: "text" })], { schema: "crm" }),
  table("legacy", [col("code", { type: "char(3)" })]),
  table("empty_schema", [col("x")], { schema: "" }),
];
const FILTER_QUERIES = ["", "   ", "public", "PUBLIC", "users", "  USERS  ", "public.users", "Public.Orders", "billing.inv", ".users", "email", "varchar", "uuid", "customer_ref", "fk_orders", "fk_inv_cust", "crm", "cid", "orders ", "zzz", "id", "char(3)", "e"];
function filterFixture() {
  return {
    tables: FILTER_TABLES,
    cases: FILTER_QUERIES.map((query) => ({ query, result: er.filterDiagramTables(FILTER_TABLES, query).map((t) => [t.schema ?? null, t.name]) })),
  };
}

// ---------------------------------------------------------------------------------------------
// grid
// ---------------------------------------------------------------------------------------------
const gridTables = (n, o = {}) =>
  Array.from({ length: n }, (_, i) => ({ name: `t${i}`, ...(o.schema ? { schema: o.schema(i) } : {}), columnCount: o.columns ? o.columns(i) : (i % 5) + 1 }));
const GRID_CASES = [
  { name: "no tables", tables: [], options: {}, multiSchema: false },
  { name: "one table", tables: gridTables(1), options: {}, multiSchema: false },
  { name: "seven tables, three columns", tables: gridTables(7), options: {}, multiSchema: false },
  { name: "thirty-six tables, six columns", tables: gridTables(36), options: {}, multiSchema: false },
  { name: "thirty-seven tables, seven columns", tables: gridTables(37), options: {}, multiSchema: false },
  { name: "explicit columns per row", tables: gridTables(10), options: { columnsPerRow: 4 }, multiSchema: false },
  { name: "zero columns per row reads as one", tables: gridTables(3), options: { columnsPerRow: 0 }, multiSchema: false },
  { name: "explicit sizes", tables: gridTables(9), options: { columnsPerRow: 3, cardWidth: 300, gapX: 10, gapY: 20, margin: 5 }, multiSchema: false },
  { name: "fixed row height", tables: gridTables(8), options: { columnsPerRow: 3, rowHeight: 200 }, multiSchema: false },
  { name: "zero row height", tables: gridTables(4), options: { columnsPerRow: 2, rowHeight: 0 }, multiSchema: false },
  { name: "fractional sizes", tables: gridTables(5), options: { columnsPerRow: 2, cardWidth: 260.5, gapX: 0.25, gapY: 3.75, margin: 0.5 }, multiSchema: false },
  { name: "multi-schema aliases schema.name", tables: gridTables(6, { schema: (i) => (i % 2 ? "b" : "a") }), options: { columnsPerRow: 3 }, multiSchema: true },
  { name: "multi-schema with the same name twice", tables: [{ name: "users", schema: "a", columnCount: 2 }, { name: "users", schema: "b", columnCount: 9 }, { name: "orders", columnCount: 1 }], options: { columnsPerRow: 3 }, multiSchema: true },
  { name: "schema present but not multi-schema", tables: gridTables(3, { schema: () => "a" }), options: {}, multiSchema: false },
  { name: "empty schema is not aliased", tables: gridTables(2, { schema: () => "" }), options: {}, multiSchema: true },
  { name: "no columns", tables: gridTables(4, { columns: () => 0 }), options: { columnsPerRow: 2 }, multiSchema: false },
];
function gridFixture() {
  return GRID_CASES.map((c) => ({
    ...c,
    result: er.layoutDiagramTables(
      c.tables.map((t) => ({ name: t.name, ...(t.schema !== undefined ? { schema: t.schema } : {}), columns: Array.from({ length: t.columnCount }, (_, i) => ({ name: `c${i}` })) })),
      c.options,
      c.multiSchema,
    ),
  }));
}

// ---------------------------------------------------------------------------------------------
// join SQL
// ---------------------------------------------------------------------------------------------
const CHAIN = [rel("r1", "orders", "user_id", "users", "id"), rel("r2", "items", "order_id", "orders", "id"), rel("r3", "items", "product_id", "products", "id")];
const JOIN_CASES = [
  { name: "no relationships", rels: [], options: {} },
  { name: "one relationship", rels: [CHAIN[0]], options: {} },
  { name: "chain", rels: CHAIN, options: {} },
  { name: "chain with inner join", rels: CHAIN, options: { joinType: "INNER JOIN" } },
  { name: "root table in the middle", rels: CHAIN, options: { rootTable: "orders" } },
  { name: "root table at the target end", rels: CHAIN, options: { rootTable: "users" } },
  { name: "root table not in any relationship", rels: CHAIN, options: { rootTable: "nowhere" } },
  { name: "empty root table", rels: CHAIN, options: { rootTable: "" } },
  { name: "cycle leaves a where", rels: [rel("c1", "a", "b_id", "b", "id"), rel("c2", "b", "c_id", "c", "id"), rel("c3", "c", "a_id", "a", "id")], options: {} },
  { name: "disconnected component is noted", rels: [rel("d1", "a", "b_id", "b", "id"), rel("d2", "x", "y_id", "y", "id")], options: {} },
  { name: "two relationships to one table join with AND", rels: [rel("m1", "orders", "a_id", "users", "id"), rel("m2", "orders", "b_id", "users", "alt_id")], options: {} },
  { name: "composite foreign key", rels: [rel("k1", "ship", "order_id", "order_items", "order_id"), rel("k2", "ship", "line_no", "order_items", "line_no")], options: {} },
  { name: "identifier needing quotes", rels: [rel("q1", "my table", "user id", "users", "id")], options: {} },
  { name: "identifier with a quote character", rels: [rel("q2", 'we"ird', 'co"l', "users", "id")], options: {} },
  { name: "schema.table ids are quoted", rels: [rel("s1", "a.orders", "user_id", "a.users", "id")], options: {} },
  { name: "identifier starting with a digit or holding a dollar sign", rels: [rel("q3", "1st", "c$1", "users", "i$d")], options: {} },
  { name: "relationships with an empty field are skipped", rels: [rel("e1", "", "a", "b", "c"), rel("e2", "a", "", "b", "c"), rel("e3", "a", "b", "c", "d")], options: {} },
  { name: "only unusable relationships", rels: [rel("e1", "", "a", "b", "c")], options: {} },
  { name: "self reference", rels: [rel("self", "emp", "manager_id", "emp", "id")], options: {} },
  { name: "target joined first", rels: [rel("t1", "b", "x", "a", "y"), rel("t2", "c", "x", "b", "y")], options: { rootTable: "a" } },
];
function joinSqlFixture() {
  return JOIN_CASES.map((c) => ({ ...c, result: er.buildDiagramJoinSql(c.rels, c.options) }));
}

// ---------------------------------------------------------------------------------------------
// localeCompare
// ---------------------------------------------------------------------------------------------
const LOCALE_CORPUS = ["Zeta", "alpha", "_x", "Order_Items", "order items", "order-items", "a1", "a10", "a2", "A", "a", "B", "b", "$x", "9", "", "ab", "aB", "Ab", "AB", "a_b", "a b", "a-b", "a.b", "a,b", "x", "X1", "x1", "~", "@a", "#a", "(a)", "[a]", "{a}", "a\tb", "user", "User", "users", "user_roles", "user-roles", "user.roles", "0", "00", "1", "a\u0001b", "ab\u007f"];
function localeCompareFixture() {
  const sign = (a, b) => Math.sign(a.localeCompare(b));
  const compare = [];
  LOCALE_CORPUS.forEach((a, i) => LOCALE_CORPUS.forEach((b, j) => compare.push([i, j, sign(a, b)])));
  const printable = [];
  for (let c = 0x09; c < 0x7f; c++) if (c <= 0x0d || c >= 0x20) printable.push(String.fromCharCode(c));
  return { corpus: LOCALE_CORPUS, compare, asciiSorted: printable.slice().sort((a, b) => a.localeCompare(b)).join("") };
}

// ---------------------------------------------------------------------------------------------
// storage
// ---------------------------------------------------------------------------------------------
/** SchemaDiagramDialog.vue `effectiveSchemaKey` (SDD:406-414), re-stated; the snippet is hashed below. */
function effectiveSchemaKeyOf({ schemaAware, database, schema, selected, allSchemas }) {
  const isAll = schemaAware && allSchemas.length > 0 && allSchemas.every((s) => selected.includes(s));
  if (!schemaAware) return database;
  if (isAll) return "__all__";
  if (selected.length === 1) return selected[0];
  if (selected.length > 1) return selected.slice().sort().join(",");
  return schema || "";
}
const KEY_CASES = [
  { schemaAware: false, database: "mydb", schema: "ignored", selected: ["a"], allSchemas: ["a"] },
  { schemaAware: false, database: "mydb", schema: "", selected: [], allSchemas: [] },
  { schemaAware: true, database: "db", schema: "public", selected: ["public"], allSchemas: ["public", "b"] },
  { schemaAware: true, database: "db", schema: "public", selected: ["public", "b"], allSchemas: ["public", "b"] },
  { schemaAware: true, database: "db", schema: "public", selected: ["b", "public"], allSchemas: ["public", "b", "c"] },
  { schemaAware: true, database: "db", schema: "public", selected: ["c", "a", "B"], allSchemas: ["a", "B", "c", "d"] },
  { schemaAware: true, database: "db", schema: "public", selected: [], allSchemas: ["public"] },
  { schemaAware: true, database: "db", schema: "", selected: [], allSchemas: [] },
  { schemaAware: true, database: "db", schema: "fallback", selected: [], allSchemas: [] },
  { schemaAware: true, database: "db", schema: "only", selected: ["only"], allSchemas: ["only"] },
  { schemaAware: true, database: "db", schema: "x", selected: ["z", "é", "a"], allSchemas: ["z", "é", "a", "q"] },
  { schemaAware: true, database: "db", schema: "x", selected: ["a"], allSchemas: [] },
];
const POSITION_CASES = [
  ["valid", '{"a":{"x":1,"y":2},"b":{"x":-3.5,"y":0}}'],
  ["extra fields are dropped", '{"a":{"x":1,"y":2,"z":9}}'],
  ["empty name skipped", '{"":{"x":1,"y":2},"a":{"x":1,"y":2}}'],
  ["array root", '[{"x":1,"y":2}]'],
  ["string root", '"text"'],
  ["null root", "null"],
  ["number root", "7"],
  ["array value skipped", '{"a":[1,2],"b":{"x":1,"y":2}}'],
  ["null value skipped", '{"a":null,"b":{"x":1,"y":2}}'],
  ["string value skipped", '{"a":"x","b":{"x":1,"y":2}}'],
  ["null coordinate", '{"a":{"x":null,"y":1},"b":{"x":1,"y":2}}'],
  ["string coordinate", '{"a":{"x":"1","y":1},"b":{"x":1,"y":2}}'],
  ["missing coordinate", '{"a":{"x":1},"b":{"y":1},"c":{"x":1,"y":2}}'],
  ["infinite coordinate", '{"a":{"x":1e999,"y":1},"b":{"x":1,"y":-1e999},"c":{"x":1,"y":2}}'],
  ["boolean coordinate", '{"a":{"x":true,"y":1}}'],
  ["not JSON", "{broken"],
  ["empty string", ""],
  ["empty object", "{}"],
  ["dotted names", '{"public.users":{"x":10,"y":20},"users":{"x":10,"y":20}}'],
];
const USABLE_CASES = [
  { saved: { a: { x: 1, y: 2 } }, names: ["a", "b"] },
  { saved: { a: { x: 1, y: 2 } }, names: ["b"] },
  { saved: {}, names: ["a"] },
  { saved: { a: { x: 1, y: 2 } }, names: [] },
  { saved: { "s.a": { x: 0, y: 0 } }, names: ["a", "s.a"] },
];
function storageFixture() {
  const key = (kind, c, d, s) => ["dbx", "diagram", kind, "v1", c, d, s].join(":");
  const positions = POSITION_CASES.map(([name, raw]) => {
    globalThis.localStorage.clear();
    globalThis.localStorage.setItem(key("positions", "c1", "db", "public"), raw);
    return { name, raw, result: ds.loadPersistedPositions("c1", "db", "public") };
  });
  globalThis.localStorage.clear();
  globalThis.localStorage.setItem(key("positions", "c1", "db", "public"), '{"a":{"x":1,"y":2}}');
  const scoped = {
    missing: ds.loadPersistedPositions("c1", "db", "other"),
    emptyConnection: ds.loadPersistedPositions("", "db", "public"),
    emptyDatabase: ds.loadPersistedPositions("c1", "", "public"),
  };
  return {
    effectiveSchemaKey: KEY_CASES.map((input) => ({ input, result: effectiveSchemaKeyOf(input) })),
    positions,
    scoped,
    hasUsablePositions: USABLE_CASES.map((c) => ({ ...c, result: ds.hasUsablePersistedPositions(c.saved, c.names) })),
    keyExample: key("positions", "c1", "db", "public"),
  };
}

// ---------------------------------------------------------------------------------------------
// source hashes
// ---------------------------------------------------------------------------------------------
function snippet(script, start, end, label) {
  const from = script.indexOf(start);
  const to = script.indexOf(end, from);
  if (from < 0 || to < 0) throw new Error(`${label}: ${start} moved`);
  return script.slice(from, to + end.length);
}
const tsText = (path) => readFileSync(join(SRC, path), "utf8");
const file = (path) => sha256(tsText(path));

function sourceHashes() {
  const sdd = sfcScript("components/diagram/SchemaDiagramDialog.vue");
  return {
    "lib/diagram/erDiagram.ts": file("lib/diagram/erDiagram.ts"),
    "lib/diagram/draft-storage.ts": file("lib/diagram/draft-storage.ts"),
    "lib/diagram/match-storage.ts": file("lib/diagram/match-storage.ts"),
    "lib/diagram/layer-store.ts": file("lib/diagram/layer-store.ts"),
    "types/diagram.ts": file("types/diagram.ts"),
    "SchemaDiagramDialog.vue#effectiveSchemaKey": sha256(snippet(sdd, "const effectiveSchemaKey = computed", "});", "SchemaDiagramDialog.vue")),
    "SchemaDiagramDialog.vue#isStoredRelationship": sha256(sfcDeclaration(sdd, "isStoredRelationship", "SchemaDiagramDialog.vue")),
    "SchemaDiagramDialog.vue#loadCustomRelationships": sha256(sfcDeclaration(sdd, "loadCustomRelationships", "SchemaDiagramDialog.vue")),
    "lib/diagram/diagram-constants.ts": file("lib/diagram/diagram-constants.ts"),
    "lib/diagram/edge-obstacle-router.ts": file("lib/diagram/edge-obstacle-router.ts"),
    "lib/diagram/ltr-auto-layout.ts": file("lib/diagram/ltr-auto-layout.ts"),
    "lib/diagram/size-layer.ts": file("lib/diagram/size-layer.ts"),
    "lib/diagram/vue-flow-adapter.ts#pickHandles": sha256(snippet(tsText("lib/diagram/vue-flow-adapter.ts"), "export function pickHandles", "\n}\n", "vue-flow-adapter.ts")),
    "lib/diagram/vue-flow-adapter.ts#isTableCanvasVisible": sha256(snippet(tsText("lib/diagram/vue-flow-adapter.ts"), "export function isTableCanvasVisible", "\n}\n", "vue-flow-adapter.ts")),
    "lib/export/diagramSvgExport.ts#orthogonalPointsBetweenTables": sha256(sfcDeclaration(tsText("lib/export/diagramSvgExport.ts"), "orthogonalPointsBetweenTables", "diagramSvgExport.ts")),
    "lib/export/diagramSvgExport.ts#handleAnchor": sha256(sfcDeclaration(tsText("lib/export/diagramSvgExport.ts"), "handleAnchor", "diagramSvgExport.ts")),
    "RelationshipEdge.vue#buildRoutedPoints": sha256(sfcDeclaration(sfcScript("components/diagram/RelationshipEdge.vue"), "buildRoutedPoints", "RelationshipEdge.vue")),
    "RelationshipEdge.vue#snapRoutedToHandles": sha256(sfcDeclaration(sfcScript("components/diagram/RelationshipEdge.vue"), "snapRoutedToHandles", "RelationshipEdge.vue")),
    "RelationshipEdge.vue#LIVE_ROUTE_LENGTH_RATIO": sha256(snippet(sfcScript("components/diagram/RelationshipEdge.vue"), "const LIVE_ROUTE_LENGTH_RATIO", ";", "RelationshipEdge.vue")),
    "SchemaDiagramDialog.vue#fillMissingTablePositions": sha256(sfcDeclaration(sdd, "fillMissingTablePositions", "SchemaDiagramDialog.vue")),
    "SchemaDiagramDialog.vue#applyInitialLayerAwareLayout": sha256(sfcDeclaration(sdd, "applyInitialLayerAwareLayout", "SchemaDiagramDialog.vue")),
    "SchemaDiagramDialog.vue#handleNodeDragStop": sha256(sfcDeclaration(sdd, "handleNodeDragStop", "SchemaDiagramDialog.vue")),
    "SchemaDiagramDialog.vue#fitAllFreeLayers": sha256(sfcDeclaration(sdd, "fitAllFreeLayers", "SchemaDiagramDialog.vue")),
    "SchemaDiagramDialog.vue#tableHeightsMap": sha256(sfcDeclaration(sdd, "tableHeightsMap", "SchemaDiagramDialog.vue")),
    "SchemaDiagramDialog.vue#canvasVisibleTables": sha256(sfcDeclaration(sdd, "canvasVisibleTables", "SchemaDiagramDialog.vue")),
    "SchemaDiagramDialog.vue#edgeObstacles": sha256(sfcDeclaration(sdd, "edgeObstacles", "SchemaDiagramDialog.vue")),
    "lib/export/diagramFormats.ts": file("lib/export/diagramFormats.ts"),
    "lib/export/diagramSvgExport.ts": file("lib/export/diagramSvgExport.ts"),
    "SchemaDiagramDialog.vue#exportSvgLayers": sha256(sfcDeclaration(sdd, "exportSvgLayers", "SchemaDiagramDialog.vue")),
    "SchemaDiagramDialog.vue#prepareTableDiagramExportGeometry": sha256(sfcDeclaration(sdd, "prepareTableDiagramExportGeometry", "SchemaDiagramDialog.vue")),
    "SchemaDiagramDialog.vue#currentDiagramSvg": sha256(sfcDeclaration(sdd, "currentDiagramSvg", "SchemaDiagramDialog.vue")),
    "SchemaDiagramDialog.vue#layerTableNameRewrite": sha256(snippet(sdd, "const rawNameCounts = new Map", "return name;\n          });", "SchemaDiagramDialog.vue")),
  };
}

// ---------------------------------------------------------------------------------------------
// constants (Task 2)
// ---------------------------------------------------------------------------------------------
function constantsFixture() {
  const values = {};
  for (const [name, value] of Object.entries(dc)) if (typeof value === "number") values[name] = value;
  return {
    values,
    tableCardHeight: [0, 1, 2, 7, 10, 100].map((columns) => ({ columns, result: dc.tableCardHeight(columns) })),
    columnsPerRow: [undefined, 0, -5, 80, 400, 519, 520, 800, 960, 1400, 2400, 5000].map((width) => ({ width: width ?? null, result: dc.columnsPerRowForWidth(width) })),
  };
}

// ---------------------------------------------------------------------------------------------
// router (Task 2)
// ---------------------------------------------------------------------------------------------
const W = dc.CARD_WIDTH;
const rect = (id, x, y, height, o = {}) => ({ id, x, y, width: o.width ?? W, height, kind: o.kind ?? "table", ...(o.kind === "layer" ? { tableNames: o.tableNames ?? [] } : {}) });
const SCENES = [
  { name: "adjacent", obstacles: [rect("A", 40, 40, 200), rect("B", 480, 40, 150)], pairs: [["A", "B"], ["B", "A"]] },
  {
    name: "blocker between",
    obstacles: [rect("A", 40, 40, 200), rect("C", 480, 20, 220), rect("B", 920, 40, 150)],
    pairs: [["A", "B"], ["B", "A"], ["A", "C"]],
  },
  { name: "blocker with a way around", obstacles: [rect("A", 40, 40, 200), rect("C", 480, 120, 100), rect("B", 920, 40, 150)], pairs: [["A", "B"], ["B", "A"]] },
  { name: "clear diagonal", obstacles: [rect("A", 40, 40, 200), rect("B", 900, 500, 150)], pairs: [["A", "B"], ["B", "A"]] },
  {
    name: "layer obstacle",
    obstacles: [rect("A", 40, 40, 200), rect("B", 920, 60, 150), rect("L1", 460, -40, 420, { kind: "layer", width: 320, tableNames: ["Z"] }), rect("L2", 20, 0, 300, { kind: "layer", width: 400, tableNames: ["A"] })],
    pairs: [["A", "B"], ["B", "A"]],
  },
  { name: "tall table", obstacles: [rect("A", 40, 40, 800), rect("B", 480, 120, 100), rect("D", 40, 960, 90)], pairs: [["A", "B"], ["B", "A"], ["A", "D"], ["D", "B"]] },
  { name: "same position", obstacles: [rect("A", 100, 100, 150), rect("B", 100, 100, 150)], pairs: [["A", "B"]] },
  { name: "stacked", obstacles: [rect("A", 40, 40, 150), rect("B", 40, 400, 150), rect("E", 460, 200, 90)], pairs: [["A", "B"], ["B", "A"]] },
];
const SIDE_PAIRS = [
  ["right", "left"],
  ["left", "right"],
  ["bottom", "top"],
  ["top", "bottom"],
];
const anchorOf = (r, side) => {
  const cx = r.x + r.width / 2;
  const cy = r.y + r.height / 2;
  if (side === "right") return { x: r.x + r.width, y: cy };
  if (side === "left") return { x: r.x, y: cy };
  if (side === "bottom") return { x: cx, y: r.y + r.height };
  return { x: cx, y: r.y };
};
const elbowOf = (s, t) => [s, Math.abs(s.x - t.x) >= Math.abs(s.y - t.y) ? { x: t.x, y: s.y } : { x: s.x, y: t.y }, t];

/** RE:23-95, `buildRoutedPoints` + the `pathResult` fallback, re-stated over the real router (hashed in sourceHashes). */
function routeEdgeOf(s, t, sourceSide, targetSide, stored, obstacles, ids) {
  const endpointRects = router.endpointRectsFromObstacles(obstacles, ids);
  const live = router.routeOrthogonalAroundObstacles({ source: s, target: t, sourcePosition: sourceSide, targetPosition: targetSide, obstacles, endpointIds: ids, offset: dc.EDGE_ROUTE_OFFSET });
  let aligned = null;
  if (stored?.length) {
    aligned = router.alignWaypointsToEndpoints(stored, s.x, s.y, t.x, t.y, { obstacles, endpointIds: ids });
    if (aligned?.length && router.pathSkimsEndpoints(aligned, endpointRects)) aligned = null;
  }
  const snap = (points) => {
    if (points.length < 2) return points;
    const out = points.map((p) => ({ ...p }));
    out[0] = { ...s };
    out[out.length - 1] = { ...t };
    return out;
  };
  if (aligned?.length && live?.length) {
    const alignedLen = router.polylineLength(aligned);
    const liveLen = router.polylineLength(live);
    if (alignedLen > 0 && liveLen <= alignedLen * 0.85) return snap(live);
    return snap(aligned);
  }
  if (aligned?.length) return snap(aligned);
  if (live?.length) return snap(live);
  return elbowOf(s, t);
}

/** Stored (ELK-like) waypoints: plain ones, and ones with 30 px handle stubs that can pass the skim check. */
function storedVariants(s, t, sourceSide, targetSide) {
  const midX = (s.x + t.x) / 2;
  const midY = (s.y + t.y) / 2;
  const horizontal = sourceSide === "left" || sourceSide === "right";
  const a = router.stubOut(s, sourceSide, 30);
  const b = router.stubIn(t, targetSide, 30);
  const stubbed = (via) => (horizontal ? [s, a, { x: a.x, y: via }, { x: b.x, y: via }, b, t] : [s, a, { x: via, y: a.y }, { x: via, y: b.y }, b, t]);
  return [
    { name: "none", stored: null },
    { name: "direct", stored: [s, t] },
    { name: "elk h-v-h", stored: [s, { x: midX, y: s.y }, { x: midX, y: t.y }, t] },
    { name: "elk v-h-v", stored: [s, { x: s.x, y: midY }, { x: t.x, y: midY }, t] },
    { name: "diagonal", stored: [s, { x: s.x + 50, y: s.y + 70 }, t] },
    { name: "plain detour", stored: [s, { x: s.x, y: s.y - 400 }, { x: t.x, y: s.y - 400 }, t] },
    { name: "single point", stored: [s] },
    { name: "stubbed mid", stored: stubbed(horizontal ? midY : midX) },
    { name: "stubbed jog", stored: stubbed(horizontal ? midY + 40 : midX + 40) },
    { name: "stubbed detour", stored: stubbed((horizontal ? Math.min(s.y, t.y) : Math.min(s.x, t.x)) - 400) },
  ];
}

function routerCases() {
  const cases = [];
  for (const scene of SCENES) {
    const byId = new Map(scene.obstacles.map((o) => [o.id, o]));
    for (const [sourceId, targetId] of scene.pairs) {
      const ids = [sourceId, targetId];
      for (const [sourceSide, targetSide] of SIDE_PAIRS) {
        const s = anchorOf(byId.get(sourceId), sourceSide);
        const t = anchorOf(byId.get(targetId), targetSide);
        const routes = [undefined, 20].map((offset) => {
          const route = router.routeOrthogonalAroundObstacles({ source: s, target: t, sourcePosition: sourceSide, targetPosition: targetSide, obstacles: scene.obstacles, endpointIds: ids, offset });
          const path = route ?? [s, t];
          const endpoints = router.endpointRectsFromObstacles(scene.obstacles, ids);
          return {
            offset: offset ?? null,
            route,
            hits: router.pathHitsObstacles(path, scene.obstacles),
            skims: router.pathSkimsEndpoints(path, endpoints, offset ?? dc.EDGE_ROUTE_OFFSET),
            skimsShort: router.pathSkimsEndpoints(path, endpoints, 10),
          };
        });
        const stored = storedVariants(s, t, sourceSide, targetSide).map(({ name, stored: points }) => ({
          name,
          stored: points,
          aligned: points ? router.alignWaypointsToEndpoints(points, s.x, s.y, t.x, t.y, { obstacles: scene.obstacles, endpointIds: ids }) : null,
          alignedBare: points ? router.alignWaypointsToEndpoints(points, s.x, s.y, t.x, t.y) : null,
          routeEdge: routeEdgeOf(s, t, sourceSide, targetSide, points, scene.obstacles, ids),
        }));
        cases.push({ scene: scene.name, ids, sourceSide, targetSide, source: s, target: t, routes, stored });
      }
    }
  }
  return cases;
}

const POLYLINES = [
  [],
  [{ x: 3, y: 4 }],
  [{ x: 0, y: 0 }, { x: 100, y: 0 }],
  [{ x: 0, y: 0 }, { x: 100, y: 0 }, { x: 100, y: 50 }],
  [{ x: 10, y: 10 }, { x: 10, y: 10 }],
  [{ x: 0, y: 0 }, { x: 0, y: 0 }, { x: 30, y: 40 }, { x: 30, y: 40 }, { x: 60, y: 40 }],
  [{ x: 1.6, y: 0.1 }, { x: 0.30000000000000004, y: 7 }, { x: -12.5, y: 1e21 }],
  [{ x: 0, y: 0 }, { x: 360, y: 0 }, { x: 360, y: 180 }, { x: 760, y: 180 }, { x: 760, y: 20 }],
];
const T_VALUES = [0, 0.18, 0.5, 0.82, 1, -0.5, 1.5];

function pickHandleCases() {
  const sources = [null, { x: 40, y: 40 }, { x: 40, y: 40 }, { x: 500, y: 300 }, { x: 40, y: 40 }, { x: 0, y: 0 }, { x: 40, y: 40 }];
  const targets = [{ x: 40, y: 40 }, null, { x: 480, y: 40 }, { x: 40, y: 40 }, { x: 40, y: 400 }, { x: 0, y: 0 }, { x: 200, y: 240 }];
  const heights = [[120, 120], [120, 120], [200, 150], [96, 300], [150, 150], [150, 150], [200, 200]];
  const cases = sources.map((source, i) => ({ source, target: targets[i], sourceHeight: heights[i][0], targetHeight: heights[i][1] }));
  // exact ties go horizontal; a vertical lead wins only when strictly larger
  cases.push({ source: { x: 0, y: 0 }, target: { x: 200, y: 200 }, sourceHeight: 360, targetHeight: 360 });
  cases.push({ source: { x: 0, y: 0 }, target: { x: -200, y: 200 }, sourceHeight: 360, targetHeight: 360 });
  cases.push({ source: { x: 0, y: 0 }, target: { x: 199, y: 200 }, sourceHeight: 360, targetHeight: 360 });
  cases.push({ source: { x: 0, y: 0 }, target: { x: 199, y: -200 }, sourceHeight: 360, targetHeight: 360 });
  return cases.map((c) => {
    const r = adapter.pickHandles(c.source ?? undefined, c.target ?? undefined, c.sourceHeight, c.targetHeight);
    return { ...c, sourceHandle: r.sourceHandle, targetHandle: r.targetHandle };
  });
}

const WAYPOINT_SETS = [
  [{ x: 0, y: 0 }],
  [{ x: 0, y: 0 }, { x: 40, y: 0 }],
  [{ x: 40, y: 0 }, { x: 0, y: 0 }],
  [{ x: 0, y: 0 }, { x: 0, y: 40 }, { x: 100, y: 40 }, { x: 100, y: 100 }],
  [{ x: 0, y: 0 }, { x: 0, y: -40 }, { x: 100, y: -40 }, { x: 100, y: -100 }],
  [{ x: 0, y: 0 }, { x: 30, y: 30 }],
  [{ x: 0, y: 0 }, { x: 30, y: -30 }],
  [{ x: 0, y: 0 }, { x: 10, y: 0 }, { x: 10, y: 80 }, { x: -50, y: 80 }],
  [{ x: 0, y: 0 }, { x: 10, y: 0 }, { x: 10, y: 80 }, { x: 30, y: 80 }, { x: 30, y: 80 }],
];

function exportPolylineCases() {
  const rel = (id, sourceTable, targetTable) => ({ id, name: id, kind: "foreign-key", sourceTable, sourceColumn: "a", targetTable, targetColumn: "b", sourceCardinality: "N", targetCardinality: "1" });
  const tables = [{ name: "A", columns: [col("a"), col("b")] }, { name: "B", columns: [col("a")] }, { name: "C", columns: Array.from({ length: 9 }, (_, i) => col(`c${i}`)) }];
  const positions = { A: { x: 40, y: 40 }, B: { x: 520, y: 80 }, C: { x: 100, y: 500 } };
  const pairs = [["A", "B"], ["B", "A"], ["A", "C"], ["C", "A"], ["B", "C"], ["C", "B"], ["A", "A"]];
  return pairs.map(([sourceTable, targetTable]) => {
    const r = rel(`${sourceTable}-${targetTable}`, sourceTable, targetTable);
    const lines = svgExport.buildTableRelationshipPolylines({ relationships: [r], positions, tables });
    const paths = svgExport.buildTableRelationshipPaths({ relationships: [r], positions, tables });
    const height = (name) => dc.tableCardHeight(tables.find((t) => t.name === name).columns.length);
    return { sourcePos: positions[sourceTable], targetPos: positions[targetTable], sourceHeight: height(sourceTable), targetHeight: height(targetTable), polyline: lines[r.id], path: paths[r.id] };
  });
}

function routerFixture() {
  return {
    scenes: SCENES,
    cases: routerCases(),
    pickHandles: pickHandleCases(),
    handlesFromWaypoints: WAYPOINT_SETS.map((points) => ({ points, result: router.handlesFromWaypoints(points) })),
    pointAlong: POLYLINES.flatMap((points) => T_VALUES.map((t) => ({ points, t, result: router.pointAlongPolyline(points, t) }))),
    polylineLength: POLYLINES.map((points) => ({ points, result: router.polylineLength(points) })),
    svgPath: POLYLINES.map((points) => ({ points, result: router.pointsToSvgPath(points) })),
    exportPolyline: exportPolylineCases(),
  };
}

// ---------------------------------------------------------------------------------------------
// layout (Task 2)
// ---------------------------------------------------------------------------------------------
const lt = (name, columns = 2, schema) => ({ name, columns: Array.from({ length: columns }, (_, i) => col(`c${i}`)), foreignKeys: [], ...(schema ? { schema } : {}) });
const layerOf = (id, tableNames, o = {}) => {
  const layer = { id, name: o.name ?? id, color: "#3b82f6", tableNames, collapsed: false, visible: o.visible ?? true, layoutMode: o.mode ?? "free" };
  if (o.position) layer.position = o.position;
  if (o.width !== undefined) layer.width = o.width;
  if (o.height !== undefined) layer.height = o.height;
  return layer;
};
const pairsOf = (list) => list.map(([sourceTable, targetTable]) => ({ sourceTable, targetTable }));
const P = (x, y) => ({ x, y });

const NAMES = ["Zeta", "alpha", "_x", "Order_Items", "order items", "Beta", "beta", "users", "Users", "orders", "a1", "a10", "a2"];
const ORDER_CASES = [
  { name: "no edges", names: NAMES, rels: [] },
  { name: "one table", names: ["only"], rels: [["only", "only"]] },
  { name: "mixed edges and isolates", names: NAMES, rels: [["Zeta", "alpha"], ["_x", "Zeta"], ["users", "orders"], ["orders", "Order_Items"]] },
  { name: "self loops and unknown names", names: NAMES, rels: [["Zeta", "Zeta"], ["ghost", "alpha"], ["a1", "a10"]] },
  { name: "case twins", names: NAMES, rels: [["Beta", "beta"], ["Users", "users"], ["order items", "Order_Items"]] },
  { name: "chain", names: ["d", "c", "b", "a"], rels: [["d", "c"], ["c", "b"], ["b", "a"]] },
  { name: "duplicate names", names: ["x", "y", "x", "z"], rels: [["x", "y"]] },
  { name: "duplicate isolates", names: ["q", "p", "q"], rels: [["p", "p"], ["a", "b"]] },
];

const GRID_TABLES = ["Zeta", "alpha", "_x", "Order_Items", "order items", "Beta", "users", "orders", "a1", "a10", "a2"].map((name, i) => lt(name, 1 + ((i * 3) % 7)));
const GRID_RELS = [["Zeta", "alpha"], ["users", "orders"], ["orders", "Order_Items"], ["a1", "a2"]];
const LTR_POSITIONS = { Zeta: P(500, 700), alpha: P(40, 40), _x: P(900, 40), Order_Items: P(100, 400), users: P(300, 60) };

function ltrCases() {
  const r = pairsOf(GRID_RELS);
  const free = layerOf("free1", ["alpha", "Zeta"], { mode: "free" });
  const freeEmpty = layerOf("free0", [], { mode: "free" });
  const freeNoPositions = layerOf("freeNP", ["a1", "a2"], { mode: "free" });
  const auto = layerOf("auto1", ["users", "orders", "Order_Items", "ghost"], { mode: "auto" });
  const hidden = layerOf("hid", ["Beta"], { mode: "auto", visible: false });
  const placed = layerOf("pl", ["_x"], { mode: "free", position: P(10, 10), width: 100, height: 100 });
  const defs = [
    ["no layers wide", [], 1400],
    ["no layers narrow", [], 500],
    ["no layers zero pane", [], 0],
    ["free layer with members", [free], 1400],
    ["free layer without members", [freeEmpty], 1400],
    ["free layer members lack positions", [freeNoPositions], 1400],
    ["auto layer", [auto], 1400],
    ["hidden layer", [hidden], 1400],
    ["mixed layers narrow", [free, auto, freeEmpty, hidden], 700],
    ["mixed layers wide", [free, auto, freeEmpty, hidden], 2600],
    ["layers wrap rows", [auto, free, placed, freeEmpty, layerOf("auto2", ["a10"], { mode: "auto" })], 800],
  ];
  return defs.map(([name, layers, paneWidth]) => {
    const input = { tables: GRID_TABLES, positions: LTR_POSITIONS, layers, paneWidth, relationships: r };
    return { name, input, result: ltr.computeLtrAutoLayout(input) };
  });
}

function sizeLayerCases() {
  const heights = { a: 100, b: 200 };
  const positions = { a: P(100, 100), b: P(600, 300), c: P(0, 0) };
  const defs = [
    ["empty", layerOf("e", [])],
    ["one table", layerOf("o", ["a"])],
    ["two tables", layerOf("t", ["a", "b"])],
    ["missing height uses 120", layerOf("m", ["c"])],
    ["no positions", layerOf("n", ["zz"])],
    ["keeps stale size, moves", layerOf("s", ["a"], { position: P(5, 5), width: 9999, height: 9999 })],
  ];
  return defs.map(([name, layer]) => {
    const copy = JSON.parse(JSON.stringify(layer));
    sizeLayer.sizeLayerToFit(copy, positions, heights);
    return { name, layer, positions, heights, result: copy };
  });
}

function findLayerCases() {
  const layers = [
    layerOf("L1", [], { position: P(0, 0), width: 200, height: 200 }),
    layerOf("L2", [], { position: P(100, 100), width: 200, height: 200 }),
    layerOf("L3", [], { position: P(0, 0), width: 50, height: 50, visible: false }),
    layerOf("L4", []),
    layerOf("L5", [], { position: P(500, 500), width: 10, height: 10 }),
  ];
  const points = [P(10, 10), P(150, 150), P(250, 250), P(300, 300), P(301, 300), P(-1, 0), P(505, 505), P(510, 510), P(0, 0)];
  const cases = [];
  for (const point of points) {
    for (const exclude of [undefined, "L2"]) {
      cases.push({ point, exclude: exclude ?? null, result: sizeLayer.findLayerAtPoint(point, layers, exclude)?.id ?? null });
    }
  }
  return { layers, cases };
}

function placeLayerCases() {
  const heights = { a: 100, b: 100 };
  const wall = [];
  for (let row = 0; row < 40; row++) wall.push(layerOf(`w${row}`, [], { position: P(40, 40 + row * 76), width: 2400, height: 60 }));
  const defs = [
    ["empty canvas", [], {}, undefined],
    ["table in the way", [], { a: P(40, 40) }, undefined],
    ["layer in the way", [layerOf("l", [], { position: P(40, 40), width: 240, height: 60 })], {}, undefined],
    ["table inside a layer is skipped", [layerOf("l", ["a"], { position: P(900, 900), width: 100, height: 100 })], { a: P(40, 40) }, undefined],
    ["hidden layer rect is ignored but still parents", [layerOf("l", ["a"], { visible: false, position: P(40, 40), width: 800, height: 800 })], { a: P(40, 40) }, undefined],
    ["crowded first row", [layerOf("l1", [], { position: P(40, 40), width: 1200, height: 60 }), layerOf("l2", [], { position: P(1300, 40), width: 1100, height: 60 })], {}, undefined],
    ["custom size and start", [], { b: P(40, 300) }, { width: 400, height: 90, startY: 280 }],
    ["row exhaustion", wall, {}, undefined],
  ];
  return defs.map(([name, layers, positions, options]) => ({ name, layers, positions, heights, options: options ?? null, result: sizeLayer.placeNewLayer(layers, positions, heights, options) }));
}

function visibleCases() {
  const layers = [layerOf("a", ["t1", "s.t2"], { visible: false }), layerOf("b", ["t3"], { visible: true })];
  const calls = [["t1"], ["s.t2"], ["t3"], ["nope"], ["x", "t1"], ["x", "t3"], ["x", ""], ["x", "nope"]];
  return { layers, cases: calls.map(([id, raw]) => ({ id, raw: raw ?? null, result: adapter.isTableCanvasVisible(id, layers, raw) })) };
}

function reflowCases() {
  const layer = layerOf("l", ["alpha"], { mode: "free", position: P(40, 40), width: 400, height: 300 });
  const hidden = layerOf("h", ["Beta"], { visible: false, position: P(0, 0), width: 100, height: 900 });
  const noGeometry = layerOf("n", ["a1"]);
  const defs = [
    ["no layers", [], 1400, undefined],
    ["layer below", [layer], 1400, undefined],
    ["hidden layer ignored", [hidden], 1400, undefined],
    ["visible layer without geometry", [noGeometry], 900, undefined],
    ["explicit origin", [layer], 600, 500],
    ["all assigned", [layerOf("all", GRID_TABLES.map((t) => t.name))], 1400, undefined],
  ];
  return defs.map(([name, layers, paneWidth, yOrigin]) => {
    const input = { tables: GRID_TABLES, positions: LTR_POSITIONS, layers, paneWidth, yOrigin };
    return { name, input: { ...input, yOrigin: yOrigin ?? null }, result: ltr.reflowUnassignedTables(input) };
  });
}

function layoutFixture() {
  return {
    tables: GRID_TABLES,
    order: ORDER_CASES.map((c) => ({ ...c, result: ltr.orderTablesByConnectivity(c.names.map((n) => lt(n)), pairsOf(c.rels)).map((t) => t.name) })),
    ltr: ltrCases(),
    reflow: reflowCases(),
    sizeLayer: sizeLayerCases(),
    findLayer: findLayerCases(),
    placeLayer: placeLayerCases(),
    canvasVisible: visibleCases(),
  };
}

// ---------------------------------------------------------------------------------------------
// export (Task 7): formats, svg, pngScale
// ---------------------------------------------------------------------------------------------
const formats = await importVue("lib/export/diagramFormats.ts");

const FORMAT_TABLES = [
  table("users", [col("id", { pk: true, nullable: false, type: "integer" }), col("email", { nullable: false, type: "varchar(255)" }), col("balance", { type: "numeric(10, 2)" }), col("note", { type: "" })]),
  table("order items", [col("order id", { pk: true, nullable: false, type: "double precision" }), col('say "hi"', { type: 'enum("a","b")' }), col("ts", { type: "timestamp with time zone" }), col("weird", { type: "decimal(10,2" }), col("ok", { type: "  text  " })], { fks: [fk("fk_items_users", "order id", "users", "id")] }),
  table("empty_table", []),
  table("Ünïcode-名", [col("名前", { pk: true, type: "varchar" }), col("x1", { type: "int unsigned" }), col("a'b", { type: "int4[]" })], { schema: "my schema" }),
  table("plain", [col("id", { pk: true, type: "int" })], { schema: "public" }),
];
const frel = (id, st, sc, tt, tc, source, target) => rel(id, st, sc, tt, tc, { source, target });
const FORMAT_RELS = [
  frel("r1", "order items", "order id", "users", "id", "N", "1"),
  frel("r2", "users", "id", "plain", "id", "1", "1"),
  frel("r3", "plain", "id", "users", "id", "1", "N"),
  frel("r4", "order items", 'say "hi"', "Ünïcode-名", "名前", "N", "N"),
];
const FORMAT_LAYERS = [
  layerOf("L1", ["users", "plain"], { name: "Core", mode: "free", position: P(40, 40), width: 400, height: 300 }),
  layerOf("L2", ["order items"], { name: "Hidden", visible: false, mode: "auto" }),
];
// keys are sorted by code point: the Rust side keeps positions in a BTreeMap
const FORMAT_POSITIONS = { "order items": P(500, 40.5), plain: P(40, 400), users: P(40, 40), "Ünïcode-名": P(900, 40) };

function jsonSnapshotOf(input) {
  return {
    meta: { connectionName: input.connectionName, database: input.database, schema: input.schemaKey, mode: "table", exportedAt: input.exportedAt },
    tables: input.tables.map((t) => ({
      name: t.name,
      schema: t.schema,
      columns: t.columns.map((c) => ({ name: c.name, dataType: c.data_type, nullable: c.is_nullable, primaryKey: c.is_primary_key })),
      foreignKeys: t.foreignKeys.map((f) => ({ name: f.name, column: f.column, refTable: f.ref_table, refColumn: f.ref_column })),
    })),
    relationships: input.relationships,
    positions: input.positions,
    layers: JSON.parse(JSON.stringify(input.layers)),
    customRelationships: input.custom,
    matchConfirms: input.matchConfirms,
    matchIgnores: input.matchIgnores,
  };
}

const FILE_NAME_INPUTS = [
  ["prod", "shop"], ["My Conn / 1", "db name"], ["", ""], ["  ", "x"], ["a/b\\c:d", "e*f?g"], ["Ünïcode 名前", "データ"], ["--lead--", "trail--"], ["a.b_c-d", "e f"], ["con", ""], ["dot.", ".dot"], ["tab\tname", "new\nline"], ["emoji 😀 name", "x"],
];

function formatsFixture() {
  const cardinalityPairs = [["N", "1"], ["1", "N"], ["1", "1"], ["N", "N"]].map(([s, t], i) => frel(`c${i}`, "a", "x", "b", "y", s, t));
  const tableSets = [
    { name: "corpus", tables: FORMAT_TABLES, rels: FORMAT_RELS },
    { name: "cardinality pairs", tables: [table("a", [col("x")]), table("b", [col("y")])], rels: cardinalityPairs },
    { name: "no tables", tables: [], rels: [] },
    { name: "tables without relationships", tables: FORMAT_TABLES.slice(0, 1), rels: [] },
    { name: "quoted relationship columns", tables: FORMAT_TABLES, rels: [frel("q", "order items", 'say "hi"', "users", "id", "N", "1"), frel("q2", "a-b", "c d", "1x", 'e"f', "N", "1")] },
  ];
  const text = tableSets.map((set) => ({ name: set.name, tables: set.tables, rels: set.rels, dbml: formats.buildDiagramDbml(set.tables, set.rels), mermaid: formats.buildDiagramMermaid(set.tables, set.rels) }));
  const jsonInputs = [
    { name: "full", connectionName: "prod", database: "shop", schemaKey: "public", exportedAt: "2026-11-23T10:00:00.123Z", tables: FORMAT_TABLES, relationships: FORMAT_RELS, positions: FORMAT_POSITIONS, layers: FORMAT_LAYERS, custom: customList([custom("users", "id", "plain", "id", { id: "" })]), matchConfirms: ["a:b"], matchIgnores: ["c:d", "e:f"] },
    { name: "empty", connectionName: "", database: "", schemaKey: "", exportedAt: "1970-01-01T00:00:00.000Z", tables: [], relationships: [], positions: {}, layers: [], custom: [], matchConfirms: [], matchIgnores: [] },
  ];
  const json = jsonInputs.map((input) => ({ ...input, result: formats.buildDiagramJson(jsonSnapshotOf(input)) }));
  const fileNames = [];
  for (const [connection, database] of FILE_NAME_INPUTS) {
    for (const format of ["svg", "png", "json", "dbml", "mermaid"]) {
      for (const mode of ["table", "engineering"]) fileNames.push({ connection, database, mode, format, result: formats.diagramExportFileName(connection, database, mode, format) });
    }
  }
  const isoMs = [0, 1, 951782400000, 1795428000123, 1700000000999, 4102444799999, -1, -86400001];
  const iso = isoMs.map((ms) => ({ ms, result: new Date(ms).toISOString() }));
  return { text, json, fileNames, iso };
}

const SVG_LAYER = (id, name, color, x, y, width, height) => ({ id, name, color, x, y, width, height });
function svgCases() {
  const cases = [];
  const run = (name, tables, rels, positions, layers, waypoints = {}) => {
    const polylines = svgExport.buildTableRelationshipPolylines({ relationships: rels, positions, tables, waypoints, cardWidth: dc.CARD_WIDTH });
    const canvas = svgExport.computeTableDiagramCanvas(tables, positions, { cardWidth: dc.CARD_WIDTH, cardHeaderHeight: dc.CARD_HEADER_HEIGHT, columnRowHeight: dc.COLUMN_ROW_HEIGHT, cardBottomPadding: dc.CARD_BOTTOM_PADDING, layers, relationshipPolylines: polylines });
    const relationshipPaths = Object.fromEntries(Object.entries(polylines).map(([id, points]) => [id, router.pointsToSvgPath(points)]));
    const svg = svgExport.buildTableDiagramSvg({ tables, relationships: rels, positions, relationshipPaths, relationshipPolylines: polylines, canvas, cardWidth: dc.CARD_WIDTH, cardHeaderHeight: dc.CARD_HEADER_HEIGHT, columnRowHeight: dc.COLUMN_ROW_HEIGHT, cardBottomPadding: dc.CARD_BOTTOM_PADDING, layers });
    cases.push({ name, tables, rels, positions, layers, waypoints, polylines, canvas, svg });
  };
  const t2 = [table("users", [col("id", { pk: true }), col("email", { type: "varchar(255)" })]), table("orders", [col("id", { pk: true }), col("user_id"), col("total", { type: "numeric(10,2)" })], { fks: [fk("fk_o_u", "user_id", "users", "id")] })];
  const r2 = [rel("o-u", "orders", "user_id", "users", "id")];
  const p2 = { users: P(40, 40), orders: P(520, 100.5) };
  run("empty", [], [], {}, []);
  run("two tables", t2, r2, p2, []);
  run("two tables, vertical", t2, r2, { users: P(40, 40), orders: P(60, 400) }, []);
  run("layered", t2, r2, p2, [SVG_LAYER("L1", "Core & Co", "#3b82f6", 20, -10, 940, 300), SVG_LAYER("L2", "Zero", "", 0, 0, 0, 10), SVG_LAYER("L3", "Grey", "", 10, 10.255, 100.5, 50)]);
  run("negative positions", t2, r2, { users: P(-300.5, -80), orders: P(100, 20) }, []);
  run("xml escape", [table("a<b&c", [col('x"y', { pk: true, type: "<int>" }), col("it's", { type: "a&b" })], { fks: [fk("f", "it's", "q", "r")] }), table("q", [col("r")])], [rel("e1", "a<b&c", "it's", "q", "r"), rel("e2", "q", "r", "a<b&c", 'x"y', { source: "1", target: "N" })], { "a<b&c": P(0, 0), q: P(500, 500) }, [SVG_LAYER("L", "<L>", '#"x', 0, 0, 700, 700)]);
  run("missing position drops the edge", t2, r2, { users: P(40, 40) }, []);
  run("stored waypoints", t2, r2, p2, [], { "o-u": [P(520, 150), P(450, 150), P(450, 80), P(400, 80)], short: [P(1, 1)] });
  run("fractional", [table("t", [col("c")])], [], { t: P(10.004, 20.996) }, [SVG_LAYER("L", "n", "#111", 0.5, 0.25, 33.333, 44.4449)]);
  return cases;
}

function pngScaleCases() {
  const defs = [[3000, 2000, 2], [8000, 8000, 1], [9000, 7000, 2], [12000, 12000, 2], [40000, 30000, 2], [0, 100, 2], [NaN, 100, 2], [100, 100, 0], [100, 100, NaN], [100, 100, -1], [16384, 16384, 2], [16384, 1, 2], [1, 16385, 2], [Infinity, 100, 2], [100, 100, Infinity], [20000, 100, 0.01]];
  const num = (n) => (Number.isNaN(n) ? "NaN" : n === Infinity ? "Infinity" : n);
  return defs.map(([width, height, requested]) => ({ width: num(width), height: num(height), requested: num(requested), result: num(formats.resolvePngExportScale(width, height, requested)) }));
}

function exportFixture() {
  return { formats: formatsFixture(), svg: svgCases(), pngScale: { max: formats.MAX_PNG_CANVAS_SIDE, min: formats.MIN_PNG_EXPORT_SCALE, cases: pngScaleCases() } };
}

export async function buildFixture() {
  return {
    generatedBy: SCRIPT,
    localeCompare: localeCompareFixture(),
    relationships: relationshipsFixture(),
    filter: filterFixture(),
    grid: gridFixture(),
    joinSql: joinSqlFixture(),
    storage: storageFixture(),
    constants: constantsFixture(),
    router: routerFixture(),
    layout: layoutFixture(),
    export: exportFixture(),
    sourceHashes: sourceHashes(),
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("diagram-parity.mjs");
if (isMain) writeOrCheck(OUTPUT, await buildFixture(), SCRIPT);
