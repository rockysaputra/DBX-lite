#!/usr/bin/env node
// Records how Vue's MongoDB document-browser logic behaves, as replayable cases for the GPUI port
// (crates/dbx-gpui/tests/document_logic.rs; plan docs/superpowers/plans/2026-11-24-gpui-p5-5-mongo-base.md
// Task 4). Paths are relative to apps/desktop/src:
//
// - `totals`: lib/document/documentQueryTotals.ts (harvest of documentQueryTotals.spec.ts), `clampDocumentPage` of
//   lib/document/elasticsearchDocumentTotals.ts (harvest of its spec plus hand cases) and hand cases for
//   `resolveDocumentQueryTotals` / `canGoNextDocumentPage`.
// - `values`: lib/mongo/mongoDocumentValues.ts, hand cases through the real module (input parsing, the grid
//   codec, update / insert / copy documents, shell literals, ids, column types).
// - `provider`: the Mongo provider of lib/app/documentStoreProvider.ts (label, preview, sort input). That module
//   imports `@dbx-app/mongo-shell`, which only vite.config.ts aliases: this generator maps it to
//   packages/mongo-shell/src/index.ts in its own resolve hook (not in the shared harness).
// - `queryInput`: filter and sort strings through the real `parseDocumentFilterInput`, `currentDocumentFilterJson`,
//   `formatDocumentQueryInput` and `currentDocumentSortJson`, each recorded as `{ok, value}` or `{error}`. The ones
//   the Rust twin (json5 normaliser, `dbx_core::mongo_shell::normalize_json_argument`) treats differently are in
//   `knownDivergences` with the reason (R7).
// - `statePayloads`: sequences through the real lib/tabs/documentBrowserStateCache.ts (the
//   documentBrowserStateCache.spec.ts rules, re-stated as op lists: R4 keeps only the memory bounds).
//
// Everything is JSON-safe (spec-harvest `plain`): `undefined` is dropped from objects, a top-level
// `undefined` result is null.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/mongo-parity.mjs [--check]
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { ROOT, SRC, importVue, sha256, writeOrCheck } from "./parity-harness.mjs";
import { plain, prepareHarvest, quiet, runSpecs } from "./spec-harvest.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/mongo-parity.json");
const SCRIPT = "scripts/gpui/mongo-parity.mjs";

const DQT = "lib/document/documentQueryTotals.ts";
const ETT = "lib/document/elasticsearchDocumentTotals.ts";
const DBX = "lib/mongo/mongoDocumentValues.ts";
const DSP = "lib/app/documentStoreProvider.ts";
const DSC = "lib/tabs/documentBrowserStateCache.ts";
const SPECS = ["lib/__tests__/document/documentQueryTotals.spec.ts", "lib/__tests__/document/elasticsearchDocumentTotals.spec.ts"];

// documentStoreProvider.ts imports `@dbx-app/mongo-shell` (vite.config.ts:74 aliases it to the package source).
const MONGO_SHELL = pathToFileURL(join(ROOT, "packages/mongo-shell/src/index.ts")).href;
registerHooks({
  resolve(specifier, context, next) {
    return next(specifier === "@dbx-app/mongo-shell" ? MONGO_SHELL : specifier, context);
  },
});

const harvest = prepareHarvest({ [DQT]: "all", [ETT]: ["clampDocumentPage"] });
await harvest.loadReal();

const totals = await importVue(DQT);
const ettMod = await importVue(ETT);
const dbx = await importVue(DBX);
const dsp = await importVue(DSP);
const cache = await importVue(DSC);

const NULL = "\u0000dbx:mongo-document-grid:null";
const PREFIX = "\u0000dbx:mongo-document-grid:";
const ESC = `${PREFIX}string:`;

/** `{ result }` of a call, or `{ throws }`. */
function call(fn) {
  try {
    return { result: plain(quiet(fn)) };
  } catch (error) {
    return { throws: String(error?.message ?? error) };
  }
}

// ---------------------------------------------------------------------------------------------
// totals
// ---------------------------------------------------------------------------------------------
async function totalsFixture() {
  const harvested = (await runSpecs(SPECS)).filter((c) => c.module === DQT || (c.module === ETT && c.fn === "clampDocumentPage"));
  const clampArgs = [
    [0, 10, undefined],
    [5, 10, undefined],
    [-3, 10, undefined],
    [0, 10, 0],
    [4, 10, 0],
    [0, 10, 1],
    [3, 10, 1],
    [1, 10, 11],
    [2, 10, 11],
    [1, 10, 10],
    [9, 10, 100],
    [10, 10, 100],
    [99, 10, 101],
    [11, 10, 101],
    [30, 333, 10000],
    [31, 333, 10000],
    [7, 0, 25],
    [7, 1, 25],
    [100, 500, 658320],
    [1316, 500, 658320],
    [1317, 500, 658320],
  ];
  const clamp = clampArgs.map(([page, pageSize, paginationTotal]) => ({ page, pageSize, paginationTotal: paginationTotal ?? null, result: ettMod.clampDocumentPage(page, pageSize, paginationTotal) }));

  const resolveArgs = [
    [0, true, undefined],
    [42, true, { page: 3, pageSize: 10, rowCount: 10 }],
    [42, false, { page: 0, pageSize: 10, rowCount: 3 }],
    [42, false, { page: 2, pageSize: 10, rowCount: 3 }],
    [42, false, { page: 2, pageSize: 10, rowCount: 10 }],
    [42, false, { page: 2, pageSize: 10, rowCount: 0 }],
    [42, false, { page: 0, pageSize: 10, rowCount: 0 }],
    [42, false, { page: 0, pageSize: 0, rowCount: 0 }],
    [42, false, { page: 0, pageSize: 10, rowCount: 11 }],
    [7, true, { page: 0, pageSize: 10, rowCount: 3 }],
    [1000000, false, undefined],
    [5, false, { page: 1, pageSize: 5, rowCount: 4 }],
  ];
  const resolve = resolveArgs.map(([total, exact, page]) => ({ total, totalIsExact: exact, page: page ?? null, result: plain(totals.resolveDocumentQueryTotals(total, exact, page)) }));

  const nextArgs = [
    { page: 0, pageSize: 10, rowCount: 10, paginationTotal: 10 },
    { page: 0, pageSize: 10, rowCount: 10, paginationTotal: 11 },
    { page: 3, pageSize: 10, rowCount: 10, paginationTotal: 42 },
    { page: 4, pageSize: 10, rowCount: 2, paginationTotal: 42 },
    { page: 0, pageSize: 10, rowCount: 10 },
    { page: 0, pageSize: 10, rowCount: 9 },
    { page: 5, pageSize: 10, rowCount: 0 },
    { page: 0, pageSize: 10, rowCount: 0, paginationTotal: 0 },
  ];
  const next = nextArgs.map((options) => ({ options: plain(options), result: totals.canGoNextDocumentPage(options) }));
  return { harvest: harvested.map(({ test, fn, args, result }) => ({ test, fn, args, result })), clamp, resolve, next };
}

// ---------------------------------------------------------------------------------------------
// values
// ---------------------------------------------------------------------------------------------
const record = (name, fn, args, run = () => dbx[fn](...args)) => ({ name, fn, args: plain(args), ...call(run) });

function valuesFixture() {
  const cases = [];
  const parse = (raw, name = `parse ${JSON.stringify(raw)}`) => cases.push(record(name, "parseMongoDocumentInputValue", [raw]));
  // The words, dates and NumberLong.
  for (const raw of ["NULL", " NULL ", "null", " Null ", "true", " true ", "TRUE", "false", "False", "ISODate(\"2024-01-02T03:04:05Z\")", " ISODate( \"2024-01-02T03:04:05Z\" ) ", "new Date('2024-01-02')", "new Date(\"2024-01-02T00:00:00.000Z\")", "ISODate(\"\")", "ISODate(\"a')", "ISODate('x\"y')", "isodate(\"2024\")", "NumberLong(\"9007199254740993\")", "NumberLong('-5')", " NumberLong( \"12\" ) ", "NumberLong(\"abc\")", "NumberLong(5)", "NumberLong(\"\")"]) parse(raw);
  // Integers: safe, boundary, int64 and beyond.
  for (const raw of ["42", " 42 ", "-7", "0", "-0", "0012", "9007199254740991", "9007199254740992", "-9007199254740991", "-9007199254740992", "9007199254740993", "-9007199254740993", "9223372036854775807", "9223372036854775808", "-9223372036854775808", "-9223372036854775809", "123456789012345678901234567890123456789012345"]) parse(raw);
  // Decimals and other numbers.
  for (const raw of ["1.10", "0.30000000000000004", "-1.50", "100.0", "1.", ".5", "1.5e3", "1e5", "1,5", "+5", "0x10", "1000000000000000000000.5", "0.000000123"]) parse(raw);
  // JSON-shaped text.
  for (const raw of ['{"a":1}', '{"a":1.10}', '{"a":9007199254740993}', '{ "a" : [1, 2] }', "[1,", "[1,2,3]", "[]", "{}", '"x"', '"ISODate(\\"2024-01-02T00:00:00Z\\")"', '{"d":"ISODate(\\"2024\\")"}', "{a:1}", '"unterminated', '{"$date":"2024-01-02"}']) parse(raw);
  // Plain text and non-string inputs.
  for (const raw of ["hello", " hello ", "", " ", "NULLx", "truex", "ISODate", "12abc"]) parse(raw);
  for (const raw of [5, 5.5, 0, true, false, null, 1e21, -3]) parse(raw, `parse raw ${JSON.stringify(raw)}`);

  // Display and the grid codec.
  const bsonValues = [null, "NULL", NULL, `${ESC}literal`, `${PREFIX}other`, PREFIX, "plain", "", 5, true, { $numberLong: "5" }, { $numberLong: 5 }, { $numberLong: "5", x: 1 }, { a: 1 }, [1], { $oid: "507f1f77bcf86cd799439011" }];
  for (const value of bsonValues) {
    cases.push(record(`display ${JSON.stringify(value)}`, "mongoDocumentDisplayValue", [value]));
    cases.push(record(`grid value ${JSON.stringify(value)}`, "mongoDocumentGridValue", [value]));
    cases.push(record(`grid editor text ${JSON.stringify(value)}`, "mongoDocumentGridEditorText", [value]));
    cases.push(record(`grid display text ${JSON.stringify(value)}`, "mongoDocumentGridDisplayText", [value]));
    cases.push(record(`grid external ${JSON.stringify(value)}`, "mongoDocumentGridExternalValue", [value]));
  }
  for (const text of [NULL, `${ESC}x`, ESC, `${PREFIX}foo`, PREFIX, "NULL", "plain", ""]) cases.push(record(`grid input ${JSON.stringify(text)}`, "mongoDocumentGridInputValue", [text]));
  for (const value of [null, NULL, `${ESC}literal`, "NULL"]) {
    const encoded = dbx.mongoDocumentGridValue(value);
    cases.push(record(`paste roundtrip ${JSON.stringify(value)}`, "buildMongoUpdateDocument", [[[0, encoded]], ["value"], { value: "before" }], () => dbx.buildMongoUpdateDocument(new Map([[0, encoded]]), ["value"], { value: "before" })));
  }

  // Update documents (`changes` is an entries list; the replay builds the map).
  const cols = ["_id", "name", "age", "tags", "note"];
  const update = (name, changes, original, columns = cols) => cases.push(record(`update ${name}`, "buildMongoUpdateDocument", [changes, columns, original], () => dbx.buildMongoUpdateDocument(new Map(changes), columns, original)));
  update("set text and number", [[1, "bob"], [2, "30"]], { name: "x", age: 5 });
  update("unset on null", [[1, null]], { name: "x" });
  update("_id is skipped", [[0, "x"]], { _id: 1 });
  update("explicit null cell", [[1, NULL]], { name: "x" });
  update("escaped string", [[1, `${ESC}lit`]], { name: "x" });
  update("decimal over a number", [[2, "1.10"]], { age: 5 });
  update("decimal without original", [[2, "1.10"]], undefined);
  update("big integer", [[2, "9007199254740993"]], { age: 5 });
  update("integer beyond int64", [[2, "99999999999999999999"]], { age: 5 });
  update("json array over a missing field", [[3, "[1,2]"]], {});
  update("json array over a string field", [[3, "[1,2]"]], { tags: "x" });
  update("number input over a string field", [[1, 5]], { name: "x" });
  update("number input without original", [[1, 5]], {});
  update("bool input over a string field", [[1, true]], { name: "x" });
  update("column out of range", [[9, "x"]], {});
  update("mixed set and unset", [[1, "NULL"], [2, null], [4, "n"]], { name: "a", age: 1, note: "z" });
  update("shell date over a string", [[4, 'ISODate("2024-01-02T03:04:05Z")']], { note: "x" });
  update("shell date over a date", [[4, 'ISODate("2024-01-02T03:04:05Z")']], { note: { $date: "2020" } });
  update("no changes", [], { name: "x" });
  update("original is an array", [[1, "5"]], [1]);
  update("original is a string", [[1, "5"]], "x");
  update("empty column name", [[1, "5"]], {}, ["_id", "", "b"]);
  update("true text over a string", [[1, "true"]], { name: "x" });
  update("true text over a number", [[1, "true"]], { name: 1 });

  const applied = (name, document, changes, columns = cols) => cases.push(record(`apply ${name}`, "applyMongoGridChangesToDocument", [document, changes, columns], () => dbx.applyMongoGridChangesToDocument(document, new Map(changes), columns)));
  applied("set and delete", { _id: 1, name: "x", age: 5, note: "n" }, [[1, "bob"], [4, null]]);
  applied("_id skipped", { _id: 1 }, [[0, "9"]]);
  applied("string field keeps the text", { _id: 1, name: "x" }, [[1, "12"]]);
  applied("not an object", [1], [[1, "x"]]);

  // Insert and copy documents.
  const insert = (name, row, columns = cols) => cases.push(record(`insert ${name}`, "buildMongoInsertDocument", [row, columns]));
  insert("skips _id and null cells", ["a", "bob", "30", null, "NULL"]);
  insert("grid null and escaped string", [null, NULL, `${ESC}NULL`, "[1,2]", "true"]);
  insert("big integer", [null, null, "9223372036854775807", null, null]);
  insert("empty column name", [null, "x", "y"], ["_id", "", "b"]);
  const copyInsert = (name, row, options, columns = cols) => cases.push(record(`copy insert ${name}`, "buildMongoCopyInsertDocument", [row, columns, options]));
  copyInsert("keeps an object id text", ["507f1f77bcf86cd799439011", "bob", "30", null, null], {});
  copyInsert("excludes primary keys", ["507f1f77bcf86cd799439011", "bob", "30", null, null], { excludePrimaryKeys: true });
  copyInsert("non-oid id stays", ["abc", "bob", null, null, null], {});
  copyInsert("grid null", [null, NULL, `${ESC}x`, null, null], {});
  const copyOriginal = (name, original, row, dirty, options, columns = cols) => cases.push(record(`copy from original ${name}`, "buildMongoCopyDocumentFromOriginal", [original, row, columns, dirty, options]));
  const original = { _id: { $oid: "507f1f77bcf86cd799439011" }, name: "x", age: { $numberLong: "5" }, tags: ["a"] };
  copyOriginal("keeps untouched fields", original, ["507f1f77bcf86cd799439011", "x", "NumberLong(\"5\")", "[\"a\"]", null], [false, false, false, false, false], {});
  copyOriginal("dirty cell replaces", original, ["507f1f77bcf86cd799439011", "bob", "NumberLong(\"5\")", "[\"a\"]", null], [false, true, false, false, false], {});
  copyOriginal("exclude primary keys", original, ["507f1f77bcf86cd799439011", "x", null, null, null], [false, false, false, false, false], { excludePrimaryKeys: true });
  copyOriginal("dirty null cell is dropped", original, ["507f1f77bcf86cd799439011", null, null, null, null], [false, true, false, false, false], {});
  copyOriginal("dirty grid null", original, ["507f1f77bcf86cd799439011", NULL, null, null, null], [false, true, false, false, false], {});
  copyOriginal("dirty number text", original, ["507f1f77bcf86cd799439011", "x", "7", null, null], [false, false, true, false, false], {});
  copyOriginal("original is not an object", [1], ["a", "b", "c", "d", "e"], [true, true, true, true, true], {});
  copyOriginal("original is null", null, ["a"], [true], {});

  // Shell literals.
  const literals = [null, true, false, 5, -2.5, 0, "s", 'q"uote', "名前\n", [], [1, "a", null], {}, { a: 1, b: { c: [] } }, { "a b": 'c"d' }, { $date: "2024-01-02T03:04:05Z" }, { $date: 5 }, { $oid: "507f1f77bcf86cd799439011" }, { $oid: "xyz" }, { $numberLong: "9007199254740993" }, { $numberInt: "5" }, { $numberDecimal: "1.5" }, { $code: "f()", $scope: { a: 1 } }, { $binary: { base64: "AA==", subType: "00" } }, { $regularExpression: { options: "i", pattern: "a" } }, { x: { $date: "2024" }, y: [{ $oid: "507f1f77bcf86cd799439011" }] }, { $date: "2024", extra: 1 }, { $undefined: true }, { $minKey: 1 }, { $uuid: "123e4567-e89b-12d3-a456-426614174000" }];
  for (const value of literals) cases.push(record(`literal ${JSON.stringify(value)}`, "formatMongoShellLiteral", [value]));

  // Ids.
  const ids = ["abc", "", "507f1f77bcf86cd799439011", { $oid: "507f1f77bcf86cd799439011" }, { $numberLong: "5" }, { $oid: 5 }, { $numberLong: "5", x: 1 }, 5, -1.5, true, null, [1, 2], { a: 1 }, [], {}, 'q"x'];
  for (const value of ids) {
    cases.push(record(`serialize id ${JSON.stringify(value)}`, "serializeMongoDocumentId", [value]));
    cases.push(record(`id for grid ${JSON.stringify(value)}`, "mongoDocumentIdForGrid", [value]));
  }

  // Column types.
  const typeCases = [
    ["numbers", [{ a: 1 }, { a: 2.5 }], ["a"]],
    ["int32 and int64 mix", [{ a: { $numberInt: "1" } }, { a: { $numberLong: "2" } }], ["a"]],
    ["same wrapper", [{ a: { $numberLong: "1" } }, { a: { $numberLong: "2" } }], ["a"]],
    ["number and wrapper", [{ a: 1 }, { a: { $numberDouble: "2" } }], ["a"]],
    ["double and decimal", [{ a: { $numberDouble: "1" } }, { a: { $numberDecimal: "2" } }], ["a"]],
    ["string breaks it", [{ a: 1 }, { a: "x" }], ["a"]],
    ["null and missing are skipped", [{ a: null }, {}, { a: 3 }], ["a"]],
    ["only null", [{ a: null }], ["a"]],
    ["wrapper with a non-string", [{ a: { $numberLong: 5 } }], ["a"]],
    ["wrapper with two keys", [{ a: { $numberLong: "5", b: 1 } }], ["a"]],
    ["array", [{ a: [1] }], ["a"]],
    ["object", [{ a: { b: 1 } }], ["a"]],
    ["bool", [{ a: true }], ["a"]],
    ["several columns", [{ a: 1, b: "x", c: { $numberInt: "1" } }], ["a", "b", "c", "d"]],
    ["no documents", [], ["a"]],
  ];
  for (const [name, documents, columns] of typeCases) cases.push(record(`column types ${name}`, "mongoDocumentGridColumnTypes", [documents, columns]));

  // Extended JSON wrapper types.
  const wrappers = [{ $oid: "x" }, { $date: "x" }, { $numberLong: "1" }, { $numberInt: "1" }, { $numberDouble: "1" }, { $numberDecimal: "1" }, { $binary: {} }, { $code: "x" }, { $code: "x", $scope: {} }, { $regularExpression: {} }, { $timestamp: {} }, { $symbol: "x" }, { $uuid: "x" }, { $maxKey: 1 }, { $minKey: 1 }, { $undefined: true }, { $dbPointer: {} }, { a: 1 }, { $oid: "x", b: 1 }, {}, [], null, "s", 5];
  for (const value of wrappers) cases.push(record(`extended type ${JSON.stringify(value)}`, "mongoExtendedJsonValueType", [value]));
  return cases;
}

// ---------------------------------------------------------------------------------------------
// provider
// ---------------------------------------------------------------------------------------------
function providerFixture() {
  const provider = dsp.documentStoreProviderFor("mongodb");
  const out = [];
  const t = (key, params) => `${key}:${params.count}`;
  for (const [total, totalIsExact] of [[5, true], [5, false], [0, true], [0, false], [10000000, false], [1234567, true]]) {
    out.push({ name: `label ${total} ${totalIsExact}`, fn: "documentsLabel", args: { total, totalIsExact }, result: provider.documentsLabel({ total, totalIsExact, t }) });
  }
  const previews = [
    ["users", undefined, undefined, 0, 100],
    ["users", "", "", 0, 100],
    ["users", "{}", "  ", 20, 50],
    ['us"ers', '{"a":1}', '{"a":-1}', 20, 50],
    ["c", '{"_id":{"$oid":"507f1f77bcf86cd799439011"}}', undefined, 0, 10],
    ["c", '{"d":{"$date":"2024-01-01T00:00:00Z"}}', '{"d":1}', 0, 10],
    ["c", '{"n":{"$numberLong":"5"}}', undefined, 0, 10],
    ["c", "{a:1}", undefined, 0, 10],
    ["c", '  {"a":1}  ', "  {b:1}  ", 0, 10],
    ["c", '{"a":1.5,"b":[1,2,{"c":null}],"e":true}', undefined, 5, 25],
    ["c", '{"r":{"$regularExpression":{"pattern":"a","options":"i"}}}', undefined, 0, 10],
    ["c", '{"a":1.0}', undefined, 0, 10],
    ["c", '{"a":9007199254740993}', undefined, 0, 10],
    ["c", '{"a b":"x\\ny","名":1}', '{"a b":-1}', 0, 10],
    ["c", "[1,2]", undefined, 0, 10],
    ["c", "null", "5", 0, 10],
    ["名前", undefined, undefined, 0, 10],
    ["c", '{"$or":[{"a":1},{"b":{"$gt":5}}]}', undefined, 100, 100],
  ];
  for (const [collection, filterJson, sortJson, skip, limit] of previews) {
    const args = { collection, filterJson, sortJson, skip, limit };
    out.push({ name: `preview ${collection} ${filterJson} ${sortJson}`, fn: "queryPreview", args: plain(args), result: provider.queryPreview(args) });
  }
  for (const [column, direction] of [["name", "asc"], ["name", "desc"], ["name", undefined], ['a"b', "asc"], ["", "asc"], ["a.b", "desc"], ["名", "asc"], ["__proto__", "asc"]]) {
    out.push({ name: `sort ${column} ${direction}`, fn: "sortInputForColumn", args: [column, direction ?? null], result: provider.sortInputForColumn(column, direction) });
  }
  out.push({ name: "labels", fn: "labels", args: [], result: { filter: provider.filterInputLabel, sort: provider.sortInputLabel } });
  return out;
}

// ---------------------------------------------------------------------------------------------
// queryInput
// ---------------------------------------------------------------------------------------------
const FILTER_INPUTS = [
  "",
  "   ",
  "{}",
  '{"a":1}',
  "  {\"a\":1}  ",
  "{a:1}",
  "{'a':1}",
  '{"a":1,}',
  '{ a: 1, b: "x" }',
  '{"a":9007199254740991}',
  '{"a":9007199254740992}',
  '{"a":9007199254740993}',
  '{"a":-9007199254740993}',
  '{"a":9223372036854775807}',
  '{"a":9223372036854775808}',
  '{"a":-9223372036854775809}',
  '{"a":18446744073709551616}',
  '{"a":123456789012345678901234567890}',
  '{"a":"9007199254740993"}',
  '{"a":[9007199254740993,1]}',
  '{"9007199254740993":1}',
  '{"a":1.5}',
  '{"a":1e3}',
  '{"a":1E21}',
  '{"a":1.0}',
  '{"a":0.30000000000000004}',
  '{"a":-0}',
  '{"a":1e400}',
  '{"_id":ObjectId("507f1f77bcf86cd799439011")}',
  '{"d":ISODate("2024-01-02T03:04:05Z")}',
  '{"d":new Date("2024-01-02")}',
  '{"n":NumberLong("9007199254740993")}',
  '{"n":NumberInt(5)}',
  '{"n":NumberDecimal("1.5")}',
  '{"x":UUID("123e4567-e89b-12d3-a456-426614174000")}',
  '{"b":BinData(0,"AA==")}',
  "{name:/^a/i}",
  "{name:/a\\/b/}",
  '{"$or":[{"a":1},{"b":{"$gt":5}}]}',
  "[1,2]",
  '"x"',
  "42",
  "null",
  "true",
  "{",
  '{"a":}',
  "abc",
  '{"a":1} extra',
  "{// c\n a:1}",
  "{/* c */ a: 1}",
  '{"a":Infinity}',
  '{"a":NaN}',
  "{a:0x10}",
  '{"a":+1}',
  '{"a": .5}',
  '{"a":1.}',
  "{\"s\":'it\\'s'}",
  '{"a":"line\\nbreak"}',
  '{"k":{"nested":{"deep":[1,2,{"x":null}]}}}',
  '{"a":undefined}',
  '{"a":1,"a":2}',
  '{"emoji":"😀","名前":"値"}',
];

const SORT_INPUTS = ["", "  ", "{}", '{"a":1}', "{a:-1}", '{"a":1,"b":-1}', "{'a':1}", '{"a":9007199254740993}', "[1]", "{", "abc"];

function queryInputFixture() {
  const filter = FILTER_INPUTS.map((input) => {
    const parsed = call(() => dsp.parseDocumentFilterInput(input, { kind: "mongodb" }));
    if (parsed.throws !== undefined) return { input, error: parsed.throws };
    return {
      input,
      ok: true,
      value: JSON.stringify(parsed.result),
      filterJson: plain(dsp.currentDocumentFilterJson(input, null, "mongodb")),
      formatted: dsp.formatDocumentQueryInput(input, "mongodb"),
    };
  });
  const sort = SORT_INPUTS.map((input) => {
    const parsed = call(() => dsp.currentDocumentSortJson(input));
    return parsed.throws !== undefined ? { input, error: parsed.throws } : { input, ok: true, json: parsed.result };
  });
  return { filter, sort };
}

/** Inputs and cases where the Rust twin differs from Vue, with the reason (R7); asserted as divergences. */
const KNOWN_DIVERGENCES = {
  values: [
    { name: 'parse "{\\"a\\":9007199254740993}"', reason: "Vue's JSON.parse rounds the integer to 9007199254740992; the Rust parse keeps the literal." },
  ],
  provider: [
    { name: "preview c {\"a\":9007199254740993} undefined", reason: "Vue's JSON.parse rounds the integer in the preview; the Rust preview prints the integer literal." },
  ],
  queryInput: [
    { input: '{"a":1e400}', reason: "Vue's JSON.parse reads 1e400 as Infinity and JSON.stringify writes null; the strict-JSON fallback keeps the literal 1e400 (json5 rejects it as too large) and the backend refuses it." },
    { input: '{"a":Infinity}', reason: "json5 reads Infinity (and NaN) as a number that serde_json stores as null; Vue's normaliser leaves it and JSON.parse rejects the text." },
    { input: '{"a":NaN}', reason: "json5 reads NaN as a number that serde_json stores as null; Vue's JSON.parse rejects the text." },
    { input: "{a:0x10}", reason: "json5 reads hexadecimal integers (16); Vue's normaliser leaves the text and JSON.parse rejects it." },
    { input: '{"a":+1}', reason: "json5 allows a leading plus sign; JSON.parse rejects it." },
    { input: '{"a": .5}', reason: "json5 allows a number starting with a dot; JSON.parse rejects it." },
    { input: '{"a":1.}', reason: "json5 allows a trailing dot after the integer part; JSON.parse rejects it." },
    { input: "sort:{'a':1}", reason: "The sort text goes through Vue's quoteUnquotedObjectKeys, which does not read single-quoted keys; the Rust sort uses the same json5 normaliser as the filter." },
  ],
};

// ---------------------------------------------------------------------------------------------
// statePayloads
// ---------------------------------------------------------------------------------------------
const data = (rows) => ({ signature: "sig", documents: Array.from({ length: rows }, (_, index) => ({ _id: String(index) })), copyDocuments: [], copyDocumentsAvailable: false, gridColumns: ["_id"], gridColumnTypes: ["objectId"], total: rows, totalIsExact: true, paginationTotal: rows, selectedIdx: null });
const conditions = (page) => ({ filterInput: `{"page":${page}}`, sortInput: `{"f":${page}}`, appliedDocumentFilter: null, documentFilterRules: [], page });
const save = (key, rows) => ({ op: "save", key, rows: rows ?? null });
const restore = (key) => ({ op: "restore", key });
const clear = (key) => ({ op: "clear", key });
const payloadOps = (count, rows = 1, prefix = "payload") => Array.from({ length: count }, (_, index) => save(`${prefix}-${index}`, rows));

function statePayloadsFixture() {
  const sequences = [
    ["round trip keeps the payload", [save("a", 2)]],
    ["a conditions-only save drops the payload", [save("a", 2), save("a", null)]],
    ["a payload at the row bound is kept", [save("a", 2000)]],
    ["a payload over the row bound is dropped", [save("a", 2001)]],
    ["an oversized save replaces a held payload", [save("a", 2), save("a", 2001)]],
    ["the eight most recent payloads are kept", payloadOps(10)],
    ["exactly eight payloads are all kept", payloadOps(8)],
    ["a restore refreshes recency", [...payloadOps(8), restore("payload-0"), save("payload-8", 1)]],
    ["a save refreshes recency", [...payloadOps(8), save("payload-0", 3), save("payload-8", 1)]],
    ["a restore of a tab without a payload changes nothing", [...payloadOps(8), save("cond-only", null), restore("cond-only"), save("payload-8", 1)]],
    ["conditions-only saves do not count toward the eight", [...payloadOps(8), save("c1", null), save("c2", null)]],
    ["clear removes a payload", [save("a", 2), clear("a")]],
    ["a cleared tab frees a slot", [...payloadOps(8), clear("payload-3"), save("payload-8", 1)]],
    ["oversized saves do not evict", [...payloadOps(8), save("big", 3000)]],
    ["tab states are isolated", [save("a", 1), save("b", null), save("c", 2000), clear("c")]],
    ["twenty tabs", payloadOps(20)],
  ];
  return sequences.map(([name, ops]) => {
    cache.resetBrowserStateCaches();
    const keys = [...new Set(ops.map((op) => op.key))];
    for (const op of ops) {
      if (op.op === "save") cache.saveDocumentBrowserState(op.key, op.rows === null ? conditions(1) : { ...conditions(1), data: data(op.rows) });
      else if (op.op === "restore") cache.restoreDocumentBrowserState(op.key);
      else cache.clearDocumentBrowserState(op.key);
    }
    const holds = Object.fromEntries(keys.map((key) => [key, cache.restoreDocumentBrowserState(key)?.data !== undefined]));
    cache.resetBrowserStateCaches();
    return { name, ops, holds };
  });
}

// ---------------------------------------------------------------------------------------------
// gridRows (P5.5 Task 6): `documentGridColumns`, `documentGridRow`, `commitLoadedDocuments` (DocumentBrowser.vue:519-578).
// Those are internals of the SFC, so the three functions are restated here over the real
// `mongoDocumentGridValue` / `mongoDocumentIdForGrid` / `mongoDocumentGridColumnTypes`. Documents travel as JSON
// text: the fixture writer sorts object keys, which would lose the first-seen column order.
// ---------------------------------------------------------------------------------------------
const GRID_ROW_CASES = [
  ["id first then first seen", ['{"a":1,"_id":1}', '{"b":2,"a":3,"c":4}'], []],
  ["a missing field is blank and an explicit null is the sentinel", ['{"_id":1,"a":null}', '{"_id":2,"b":"x"}'], []],
  ["object and array cells are compact JSON", ['{"_id":1,"o":{"x":1,"y":[1,"z"]},"l":[1,2],"e":{},"n":[]}'], []],
  ["id forms", ['{"_id":{"$oid":"507f1f77bcf86cd799439011"}}', '{"_id":"plain"}', '{"_id":7}', '{"_id":{"$numberLong":"5"}}', '{"_id":{"k":1}}', '{"_id":null}', '{"_id":true}'], []],
  ["number long and extended cells", ['{"_id":1,"n":{"$numberLong":"5"},"d":{"$date":"2024-01-01T00:00:00Z"},"i":{"$numberInt":"3"},"f":{"$numberDouble":"1.5"}}'], []],
  ["reserved strings are escaped", [`{"_id":1,"s":"${"\\u0000dbx:mongo-document-grid:null"}","t":"NULL"}`], []],
  ["scalars", ['{"_id":1,"b":true,"n":-3,"f":2.5,"s":"text","z":0}'], []],
  ["numeric column types", ['{"_id":1,"a":1,"b":{"$numberLong":"2"},"c":"x"}', '{"_id":2,"a":{"$numberLong":"3"},"b":{"$numberLong":"4"},"c":null}'], []],
  ["never loaded and empty", [], []],
  ["empty keeps the established columns", [], ["_id", "a", "b"]],
  ["emptied collection keeps real columns", [], ["_id", "name", "age"]],
  ["unicode and spaced keys", ['{"_id":1,"名":1,"a b":2}'], []],
];

function gridRowsFixture() {
  const columnsOf = (docs) => {
    const keys = new Set(["_id"]);
    for (const doc of docs) for (const key of Object.keys(doc)) if (key !== "_id") keys.add(key);
    return [...keys];
  };
  const rowOf = (doc, columns) =>
    columns.map((column) => {
      const raw = doc[column];
      if (raw === undefined) return "";
      const value = dbx.mongoDocumentGridValue(raw);
      if (value === undefined || value === null) return null;
      if (column === "_id") return dbx.mongoDocumentIdForGrid(value);
      if (typeof value === "object") return JSON.stringify(value);
      if (typeof value === "string" || typeof value === "number" || typeof value === "boolean") return value;
      return String(value);
    });
  return GRID_ROW_CASES.map(([name, texts, previous]) => {
    const documents = texts.map((text) => JSON.parse(text));
    const fresh = documents.length > 0 || previous.length === 0;
    const columns = fresh ? columnsOf(documents) : previous;
    return {
      name,
      documents: texts,
      previousColumns: previous,
      columns,
      columnTypes: fresh ? dbx.mongoDocumentGridColumnTypes(documents, columns) : null,
      rows: documents.map((doc) => plain(rowOf(doc, columns))),
    };
  });
}

export async function buildFixture() {
  const hash = (path) => sha256(readFileSync(join(SRC, path), "utf8"));
  return {
    generatedBy: SCRIPT,
    totals: await totalsFixture(),
    values: valuesFixture(),
    provider: providerFixture(),
    queryInput: queryInputFixture(),
    statePayloads: statePayloadsFixture(),
    gridRows: gridRowsFixture(),
    knownDivergences: KNOWN_DIVERGENCES,
    sourceHashes: Object.fromEntries([DQT, ETT, DBX, DSP, DSC].map((path) => [path, hash(path)])),
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("mongo-parity.mjs");
if (isMain) writeOrCheck(OUTPUT, await buildFixture(), SCRIPT);
