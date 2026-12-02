#!/usr/bin/env node
// Records how Vue's Field Lineage logic behaves, as replayable cases for the GPUI port
// (crates/dbx-gpui/tests/lineage_logic.rs; plan docs/superpowers/plans/2026-11-23-gpui-p4-5-er-diagram.md
// Task 8). Paths are relative to apps/desktop/src:
//
// - lib/diagram/fieldLineage.ts: `analyzeFieldLineage`, `summarizeLineageCounts`, `identifierInSql`,
//   and the private `snippetAround` (compiled verbatim from the file text).
// - components/lineage/FieldLineageDialog.vue: `itemRank`, `itemPrimaryLabel`, `itemDescription`,
//   `itemKindLabel` and `prioritizeTargetTable` are compiled verbatim from the script block (`t`
//   answers `<key>` or `<key>|<target>`); the filter and sort of the `filteredItems` computed is
//   re-stated in `filterItems` and its source is hashed.
// - lib/diagram/__tests__/fieldLineage.spec.ts: every `identifierInSql` call the spec makes
//   (spec-harvest.mjs); the source-text check for lookbehind records no call.
//
// Everything is JSON-safe.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/lineage-parity.mjs [--check]
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { ROOT, SRC, evalSfcDeclaration, importVue, sfcDeclaration, sfcScript, sha256, writeOrCheck } from "./parity-harness.mjs";
import { prepareHarvest, runSpecs } from "./spec-harvest.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/lineage-parity.json");
const SCRIPT = "scripts/gpui/lineage-parity.mjs";
const LOGIC = "lib/diagram/fieldLineage.ts";
const DIALOG = "components/lineage/FieldLineageDialog.vue";
const SPEC = "lib/diagram/__tests__/fieldLineage.spec.ts";

const harvest = prepareHarvest({ [LOGIC]: "all" });
await harvest.loadReal();
const fl = await importVue(LOGIC);

const logicSource = readFileSync(join(SRC, LOGIC), "utf8");
const dialogScript = sfcScript(DIALOG);

// ---------------------------------------------------------------------------------------------
// Vue code compiled from its own text
// ---------------------------------------------------------------------------------------------
const snippetAround = evalSfcDeclaration(sfcDeclaration(logicSource, "snippetAround", LOGIC), "snippetAround", {}, LOGIC);

// `t` answers the key (and the interpolated target) so the mapping from item to message is recorded.
const t = (key, args) => (args && "target" in args ? `${key}|${args.target}` : key);
const props = { prefillColumn: "" };
const scope = { t, props };
const dialogFn = (name) => evalSfcDeclaration(sfcDeclaration(dialogScript, name, DIALOG), name, scope, DIALOG);
const itemRank = dialogFn("itemRank");
const itemPrimaryLabel = dialogFn("itemPrimaryLabel");
const itemDescription = dialogFn("itemDescription");
const itemKindLabel = dialogFn("itemKindLabel");
// A generic signature (`<T extends { name: string }>`) defeats sfcDeclaration's bracket scan, so the
// function is cut out by its first and last line.
const prioritizeSource = snippetOf(dialogScript, "function prioritizeTargetTable", "\n}\n", DIALOG);
const prioritizeTargetTable = evalSfcDeclaration(prioritizeSource, "prioritizeTargetTable", scope, DIALOG);

/** The `filteredItems` computed of the dialog (`FLD:77-90`), with the filter and query as arguments. */
function filterItems(items, filter, searchText, kindLabel, description) {
  const query = searchText.trim().toLowerCase();
  return items
    .filter((item) => filter === "all" || item.confidence === filter)
    .filter((item) => {
      if (!query) return true;
      return [item.title, item.schema, item.table, item.column, item.sqlSnippet, kindLabel(item), description(item)].some((value) =>
        String(value ?? "")
          .toLowerCase()
          .includes(query),
      );
    })
    .sort((a, b) => itemRank(a) - itemRank(b));
}
const testKindLabel = (item) => `kind:${item.kind}`;
const testDescription = (item) => `desc:${item.id}`;

// ---------------------------------------------------------------------------------------------
// builders
// ---------------------------------------------------------------------------------------------
const fk = (name, column, ref_table, ref_column) => ({ name, column, ref_table, ref_column });
const table = (name, columns, o = {}) => {
  const out = { name, columns, foreignKeys: o.fks ?? [] };
  if (o.schema !== undefined) out.schema = o.schema;
  if (o.noFks) delete out.foreignKeys;
  return out;
};
const view = (name, ddl, schema) => (schema === undefined ? { name, ddl } : { name, ddl, schema });
const history = (id, sql, executed_at) => (executed_at === undefined ? { id, sql } : { id, sql, executed_at });

// ---------------------------------------------------------------------------------------------
// analyze
// ---------------------------------------------------------------------------------------------
function analyzeCases() {
  const cases = [];
  const add = (name, target, tables, views, histories) => {
    const input = { target, tables, views, histories };
    cases.push({ name, input, result: fl.analyzeFieldLineage(input) });
  };

  const shop = [
    table("customers", ["id", "name"], { schema: "public" }),
    table("orders", ["id", "customer_id", "total"], { schema: "public", fks: [fk("fk_orders_customer", "customer_id", "customers", "id")] }),
    table("invoices", ["id", "order_id", "customer_id"], { schema: "public", fks: [fk("fk_inv_order", "order_id", "orders", "id")] }),
  ];
  const shopViews = [
    view("v_orders", "CREATE VIEW v_orders AS SELECT o.id, c.name FROM orders o JOIN customers c ON c.id = o.customer_id", "public"),
    view("v_names", "CREATE VIEW v_names AS SELECT name FROM customers", "public"),
    view("v_ids", "CREATE VIEW v_ids AS SELECT customer_id FROM audit", "public"),
  ];
  const shopHistory = [
    history("h1", "SELECT * FROM orders WHERE customer_id = 1", "2026-11-01 10:00:00"),
    history("h2", "UPDATE audit SET customer_id = 2"),
    history("h3", "SELECT 1"),
  ];
  add("outgoing foreign key from the target table", { schema: "public", table: "orders", column: "customer_id" }, shop, shopViews, shopHistory);
  add("incoming foreign key to the target", { schema: "public", table: "customers", column: "id" }, shop, shopViews, shopHistory);
  add("no schema on the target", { table: "orders", column: "customer_id" }, shop.map((t0) => ({ ...t0, schema: undefined })), [], []);
  add("same-name columns skip the target table", { schema: "public", table: "orders", column: "customer_id" }, shop, [], []);
  add("target schema mismatch", { schema: "other", table: "orders", column: "customer_id" }, shop, shopViews, shopHistory);
  add(
    "quoted and mixed-case names",
    { schema: '"Public"', table: "[Orders]", column: "`Customer_ID`" },
    [
      table("orders", ["Customer_Id", "id"], { schema: "public", fks: [fk("fk_q", "CUSTOMER_ID", '"Customers"', "[Id]")] }),
      table('"Customers"', ["Id"], { schema: "public" }),
      table("Other", ["customer_id"], { schema: "PUBLIC" }),
    ],
    [view("v_q", 'CREATE VIEW v_q AS SELECT "customer_id", `x` FROM [orders]', "public")],
    [history("hq", "select [CUSTOMER_ID] from `Orders`")],
  );
  add("foreign keys omitted", { schema: "public", table: "orders", column: "customer_id" }, [table("orders", ["customer_id"], { schema: "public", noFks: true })], [], []);
  add("an empty target column name", { table: "orders", column: "" }, shop, shopViews, shopHistory);

  // identifiers embedded in longer ones do not match
  add(
    "embedded identifiers are not references",
    { schema: "public", table: "orders", column: "customer_id" },
    [],
    [view("v_embed", "SELECT customer_identifier, archived_customer_id, customer_id_v2, $customer_id FROM orders")],
    [history("he1", "SELECT archived_customer_id"), history("he2", "SELECT customer_id")],
  );

  // more than 20 matching histories: the first 20 after the filter
  const manyHistories = [];
  for (let i = 0; i < 32; i++) manyHistories.push(history(`m${i}`, i % 5 === 0 ? `SELECT x FROM t${i}` : `SELECT customer_id FROM ${i % 2 ? "orders" : "other"} /* ${i} */`, i % 3 ? `2026-11-${String(10 + (i % 18)).padStart(2, "0")}` : undefined));
  add("more than 20 matching histories", { schema: "public", table: "orders", column: "customer_id" }, [], [], manyHistories);

  // more than 40 same-name columns: the first 40
  const wide = [table("orders", ["customer_id"], { schema: "public" })];
  for (let i = 0; i < 45; i++) wide.push(table(`t${i}`, ["id", i % 4 === 0 ? "CUSTOMER_ID" : "customer_id", "customer_id"], { schema: i % 2 ? "public" : "other" }));
  add("more than 40 same-name columns", { schema: "public", table: "orders", column: "customer_id" }, wide, [], []);

  // snippets: non-ASCII before the needle, the start, the end and a long ddl
  const long = `${"x".repeat(150)} customer_id ${"y".repeat(150)}`;
  add(
    "snippet windows",
    { schema: "public", table: "orders", column: "customer_id" },
    [],
    [
      view("v_naive", "naïve 😀 customer_id", "public"),
      view("v_start", "customer_id FROM orders", "public"),
      view("v_end", "SELECT FROM orders WHERE customer_id", "public"),
      view("v_long", long, "public"),
      view("v_emoji_long", `${"😀".repeat(60)} customer_id ${"é".repeat(60)}`, "public"),
      view("v_quoted", `${"z".repeat(100)} "customer_id" ${"z".repeat(100)}`),
    ],
    [history("hs", `${"😀 ".repeat(70)}customer_id orders${" ñ".repeat(70)}`)],
  );
  return cases;
}

// ---------------------------------------------------------------------------------------------
// identifierInSql
// ---------------------------------------------------------------------------------------------
const IDENTIFIER_MATRIX = [
  ["customer_id = 1", "customer_id"],
  ["SELECT account.customer_id", "customer_id"],
  ["SELECT (CUSTOMER_ID)", "customer_id"],
  ["SELECT customer_identifier", "customer_id"],
  ["SELECT archived_customer_id", "customer_id"],
  ["SELECT customer_id_v2", "customer_id"],
  ["SELECT $customer_id", "customer_id"],
  ["SELECT customer_id$", "customer_id"],
  ['SELECT "customer_id"', "customer_id"],
  ["SELECT `customer_id`", "customer_id"],
  ["SELECT [customer_id]", "customer_id"],
  ['SELECT x"customer_id"y', "customer_id"],
  ["SELECT x[customer_id]y", "customer_id"],
  ["SELECT 'customer_id'", "customer_id"],
  ["SELECT customer_id", "Customer_ID"],
  ["SELECT 1customer_id", "customer_id"],
  ["SELECT customer_id1", "customer_id"],
  ["SELECT é.customer_id", "customer_id"],
  ["SELECT ücustomer_id", "customer_id"],
  ["SELECT 😀customer_id", "customer_id"],
  ["SELECT customer_idé", "customer_id"],
  ["customer_id", "customer_id"],
  ["", "customer_id"],
  ["customer_id", ""],
  ["", ""],
  ["a.b", "a.b"],
  ["SELECT a.b FROM t", "a.b"],
  ["SELECT axb FROM t", "a.b"],
  ["x (a+b) y", "a+b"],
  ["x (a+b) y", "a*b"],
  ["SELECT [a]]b]", "a]b"],
  ['SELECT "a.b"', "a.b"],
  ["SELECT İd FROM t", "id"],
  ["SELECT ID FROM t", "İD"],
  ["ORDERS\nWHERE", "orders"],
  ["a\tcustomer_id\tb", "customer_id"],
];

// ---------------------------------------------------------------------------------------------
// snippetAround
// ---------------------------------------------------------------------------------------------
function snippetCases() {
  const pairs = [
    ["customer_id FROM orders", "customer_id"],
    ["SELECT FROM orders WHERE customer_id", "customer_id"],
    ["SELECT customer_id FROM orders", "customer_id"],
    ["naïve 😀 customer_id", "customer_id"],
    [`${"x".repeat(150)} customer_id ${"y".repeat(150)}`, "customer_id"],
    [`${"x".repeat(81)}customer_id${"y".repeat(81)}`, "customer_id"],
    [`${"x".repeat(80)}customer_id${"y".repeat(80)}`, "customer_id"],
    [`${"x".repeat(79)}customer_id${"y".repeat(81)}`, "customer_id"],
    [`${"😀".repeat(60)} customer_id ${"é".repeat(60)}`, "customer_id"],
    [`${"😀".repeat(41)}customer_id`, "customer_id"],
    [`customer_id${"😀".repeat(41)}`, "customer_id"],
    ["SELECT CUSTOMER_ID FROM t", "customer_id"],
    ["SELECT customer_id FROM t", "CUSTOMER_ID"],
    ["SELECT 1", "customer_id"],
    ["x".repeat(300), "customer_id"],
    ["😀".repeat(200), "customer_id"],
    ["ab😀cd", "😀"],
    ["", "customer_id"],
    ["abc", ""],
    ["İstanbul customer_id", "customer_id"],
    [`${"İ".repeat(100)} customer_id ${"y".repeat(100)}`, "customer_id"],
    ["SELECT\n  customer_id\nFROM\n  orders", "customer_id"],
  ];
  return pairs.map(([sql, needle]) => ({ sql, needle, result: snippetAround(sql, needle) }));
}

// ---------------------------------------------------------------------------------------------
// item-level helpers
// ---------------------------------------------------------------------------------------------
const KINDS = ["foreignKey", "viewReference", "historyReference", "sameName"];
const CONFIDENCES = ["certain", "likely", "possible"];
const DIRECTIONS = ["incoming", "outgoing", "reference"];

function rankCases() {
  const out = [];
  for (const kind of KINDS) for (const confidence of CONFIDENCES) out.push({ kind, confidence, result: itemRank({ kind, confidence }) });
  return out;
}

function itemTextCases() {
  const out = [];
  const bases = [
    { kind: "foreignKey", direction: "outgoing", confidence: "certain", table: "customers", column: "id", title: "title-a", schema: "public" },
    { kind: "foreignKey", direction: "incoming", confidence: "certain", table: "orders", column: "customer_id", title: "title-b" },
    { kind: "viewReference", direction: "reference", confidence: "likely", table: "v_orders", title: "title-c" },
    { kind: "viewReference", direction: "reference", confidence: "possible", table: "v_names", title: "title-d" },
    { kind: "historyReference", direction: "reference", confidence: "likely", title: "title-e" },
    { kind: "historyReference", direction: "reference", confidence: "possible", title: "title-f" },
    { kind: "sameName", direction: "reference", confidence: "possible", table: "t1", column: "customer_id", title: "title-g" },
    { kind: "sameName", direction: "reference", confidence: "possible", table: "t2", column: "", title: "title-h" },
    { kind: "sameName", direction: "reference", confidence: "possible", table: "", column: "x", title: "title-i" },
    { kind: "foreignKey", direction: "outgoing", confidence: "certain", title: "title-j" },
  ];
  for (const [i, base] of bases.entries()) {
    const item = { id: `i${i}`, ...base };
    for (const prefillColumn of ["customer_id", "id"]) {
      props.prefillColumn = prefillColumn;
      out.push({ item, prefillColumn, primaryLabel: itemPrimaryLabel(item), description: itemDescription(item), kindLabel: itemKindLabel(item) });
    }
  }
  props.prefillColumn = "";
  return out;
}

function filterFixture(items) {
  const cases = [];
  const queries = ["", "  ", "CUSTOMER", " customer_id ", "desc:fk-in", "kind:viewreference", "kind:samename", "select", "public", "title", "naïve", "zzz", "v_orders"];
  for (const filter of ["all", ...CONFIDENCES]) {
    for (const query of queries) {
      cases.push({ filter, query, ids: filterItems(items, filter, query, testKindLabel, testDescription).map((item) => item.id) });
    }
  }
  return { items, cases };
}

function prioritizeCases() {
  const lists = [
    [["a", "b", "orders", "c"], "orders"],
    [["orders", "a", "b"], "orders"],
    [["a", "b"], "orders"],
    [["a", "Orders", "orders", "orders", "z"], "orders"],
    [[], "orders"],
  ];
  return lists.map(([names, target]) => ({ names, target, result: prioritizeTargetTable(names.map((name) => ({ name })), target).map((entry) => entry.name) }));
}

// ---------------------------------------------------------------------------------------------
// source hashes
// ---------------------------------------------------------------------------------------------
function snippetOf(script, start, end, label) {
  const from = script.indexOf(start);
  const to = script.indexOf(end, from);
  if (from < 0 || to < 0) throw new Error(`${label}: ${start} moved`);
  return script.slice(from, to + end.length);
}

function sourceHashes() {
  return {
    [LOGIC]: sha256(logicSource),
    [SPEC]: sha256(readFileSync(join(SRC, SPEC), "utf8")),
    "FieldLineageDialog.vue#filteredItems": sha256(snippetOf(dialogScript, "const filteredItems = computed", "});", DIALOG)),
    "FieldLineageDialog.vue#itemRank": sha256(sfcDeclaration(dialogScript, "itemRank", DIALOG)),
    "FieldLineageDialog.vue#itemPrimaryLabel": sha256(sfcDeclaration(dialogScript, "itemPrimaryLabel", DIALOG)),
    "FieldLineageDialog.vue#itemDescription": sha256(sfcDeclaration(dialogScript, "itemDescription", DIALOG)),
    "FieldLineageDialog.vue#itemKindLabel": sha256(sfcDeclaration(dialogScript, "itemKindLabel", DIALOG)),
    "FieldLineageDialog.vue#prioritizeTargetTable": sha256(prioritizeSource),
    "FieldLineageDialog.vue#itemOpenTarget": sha256(sfcDeclaration(dialogScript, "openItemTarget", DIALOG)),
  };
}

/**
 * A slice that splits a surrogate pair leaves a lone surrogate, which JSON cannot carry as UTF-8 text
 * (serde_json rejects the escape). The Rust side converts the same slice lossy, so each lone surrogate
 * is recorded as U+FFFD.
 */
function wellFormed(value) {
  if (typeof value === "string") return value.toWellFormed();
  if (Array.isArray(value)) return value.map(wellFormed);
  if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, wellFormed(v)]));
  return value;
}

export async function buildFixture() {
  return wellFormed(await rawFixture());
}

async function rawFixture() {
  const analyze = analyzeCases();
  const spec = (await runSpecs([SPEC])).filter((c) => c.fn === "identifierInSql");
  const identifier = IDENTIFIER_MATRIX.map(([sql, id]) => ({ sql, identifier: id, result: fl.identifierInSql(sql, id) }));
  // Items for the filter: every analyzed item of the first cases, plus one of each kind and confidence.
  const filterSource = [];
  const seen = new Set();
  for (const c of analyze.slice(0, 2).concat(analyze.filter((x) => x.name === "snippet windows"))) {
    for (const item of c.result.items) {
      if (!seen.has(item.id)) {
        seen.add(item.id);
        filterSource.push(item);
      }
    }
  }
  const counts = analyze.map((c) => ({ name: c.name, result: fl.summarizeLineageCounts(c.result.items) }));
  return {
    generatedBy: SCRIPT,
    analyze,
    counts,
    identifier: { matrix: identifier, spec },
    snippet: snippetCases(),
    rank: rankCases(),
    itemText: itemTextCases(),
    filter: filterFixture(filterSource),
    prioritize: prioritizeCases(),
    constants: { directions: DIRECTIONS, kinds: KINDS, confidences: CONFIDENCES },
    sourceHashes: sourceHashes(),
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("lineage-parity.mjs");
if (isMain) writeOrCheck(OUTPUT, await buildFixture(), SCRIPT);
