#!/usr/bin/env node
// Records how Vue's SQL parameter, `@set` variable and execution-target code behaves, as
// replayable cases for the GPUI port (crates/dbx-gpui/tests/sql_params_parity.rs, plan
// docs/superpowers/plans/2026-11-07-gpui-p2-8-editor-settings.md Task 8). Paths are relative to
// apps/desktop/src:
//
// - lib/sql/sqlParameters.ts: `extractSqlParameterDescriptors`, `extractSqlParameters`,
//   `readSqlBracedParameterAt`, `substituteSqlParameters`, `sqlParameterLiteral`, over a corpus × the
//   databases × the enabled-syntax sets.
// - lib/sql/sqlVariables.ts `expandSqlVariables`, lib/sql/sqlVariableSyntax.ts,
//   lib/sql/sqlParameterHistory.ts (over an in-memory localStorage), lib/sql/sqlExecutionTarget.ts
//   (pure parts), lib/database/jdbcDialect.ts `effectiveDatabaseTypeForConnection`.
// - composables/useSqlExecution.ts: `supportsSqlTemplateParameters` (imported; the stores it
//   imports are stand-ins), and the closures `resolvedExecutableSql` + `prepareSqlParameterDialog`
//   compiled from their verbatim text and run against the real modules (the `pipeline` cases:
//   what Run does between the editor text and the parameter dialog).
// - components/editor/SqlParameterDialog.vue script-local code, compiled verbatim: the value
//   editing ops, Use raw for all, Clear values, history filter, Ignore and Execute.
// - `harvest`: every call lib/__tests__/sql/{sqlParameters, sqlVariables, sqlVariableSyntax,
//   sqlExecutionTarget, sqlParameterHistory}.spec.ts make into those modules (spec-harvest.mjs).
//
// Offsets (`start`, `end`, `from`, `to`, `cursorPos`, `sourceOffset`) are UTF-16 code units, as
// in JavaScript; `utf8` on a corpus entry says whether the SQL is ASCII (then they are bytes too).
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/sql-params-parity.mjs [--check]
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { ROOT, SRC, evalSfcDeclaration, importVue, installLocalStorage, sfcDeclaration, sfcScript, sha256, strict, writeOrCheck } from "./parity-harness.mjs";
import { installPlatform, plain, prepareHarvest, runSpecs } from "./spec-harvest.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/sql-params-parity.json");
const SCRIPT = "scripts/gpui/sql-params-parity.mjs";
process.env.TZ = "UTC";
installPlatform("MacIntel");
let storage = installLocalStorage();

const harvest = prepareHarvest(
  {
    "lib/sql/sqlParameters.ts": "all",
    "lib/sql/sqlVariables.ts": "all",
    "lib/sql/sqlVariableSyntax.ts": "all",
    "lib/sql/sqlExecutionTarget.ts": "all",
    "lib/sql/sqlParameterHistory.ts": "all",
  },
  {
    "stores/queryStore.ts": { names: ["useQueryStore"], keep: true },
    "stores/historyStore.ts": { names: ["useHistoryStore"], keep: true },
    "stores/connectionStore.ts": { names: ["useConnectionStore"], keep: true },
    "stores/settingsStore.ts": { names: ["useSettingsStore"], keep: true },
    "stores/productionSafetyStore.ts": { names: ["useProductionSafetyStore"], keep: true },
    "composables/useToast.ts": { names: ["useToast"], keep: true },
  },
);
await harvest.loadReal();

const sp = await importVue("lib/sql/sqlParameters.ts");
const sv = await importVue("lib/sql/sqlVariables.ts");
const vs = await importVue("lib/sql/sqlVariableSyntax.ts");
const target = await importVue("lib/sql/sqlExecutionTarget.ts");
const history = await importVue("lib/sql/sqlParameterHistory.ts");
const jdbc = await importVue("lib/database/jdbcDialect.ts");
const exec = await importVue("composables/useSqlExecution.ts");

const SPECS = ["lib/__tests__/sql/sqlParameters.spec.ts", "lib/__tests__/sql/sqlVariables.spec.ts", "lib/__tests__/sql/sqlVariableSyntax.spec.ts", "lib/__tests__/sql/sqlExecutionTarget.spec.ts", "lib/__tests__/sql/sqlParameterHistory.spec.ts"];

const isAscii = (s) => /^[\x00-\x7f]*$/.test(s);
const tryCall = (fn) => {
  try {
    return { result: plain(fn()) };
  } catch (error) {
    return { throws: String(error?.message ?? error) };
  }
};

// ---------------------------------------------------------------------------------------------
// Corpus
// ---------------------------------------------------------------------------------------------
const CORPUS = [
  // Every syntax, alone and mixed.
  ["positional", "SELECT * FROM t WHERE a = ? AND b = ?"],
  ["named", "SELECT * FROM t WHERE id = :id AND name = :name AND id2 = :id"],
  ["shell", "SELECT * FROM ${schema}.t WHERE id = ${id}"],
  ["mybatis", "SELECT * FROM t WHERE id = #{id} AND tenant = #{ tenant.id }"],
  ["sqlserver", "SELECT * FROM t WHERE id = @id AND name = @Name AND id = @ID"],
  ["mixed", "SELECT ? , :a, ${b}, #{c}, @d FROM t"],
  // Contexts that must not be parameters.
  ["string literal", "SELECT ':x', '?', '${y}', '#{z}', '@w', 'it''s :q' FROM t WHERE a = :real"],
  ["double-quoted identifier", 'SELECT "col:x", "a?" FROM t WHERE b = :b'],
  ["line comment", "SELECT 1 -- :ignored ? ${no}\nWHERE a = :a"],
  ["hash comment mysql", "SELECT 1 # :ignored\nFROM t WHERE a = :a"],
  ["block comment", "SELECT /* :x ? @y */ :z"],
  ["nested block comment", "SELECT /* outer /* :inner */ :still */ :after"],
  ["postgres cast", "SELECT a::int, b :: text, :p::date FROM t"],
  ["postgres dollar quote", "SELECT $$ :x ? $$, $tag$ :y $tag$, :z"],
  ["postgres E string", "SELECT E'\\' :x', :y"],
  ["postgres jsonb ? operator", "SELECT data ? 'k', data ?| array['a'], data ?& array['b'] FROM t WHERE id = ?"],
  ["postgres ? after keyword", "SELECT * FROM t WHERE a = ? OR ? IS NULL LIMIT ?"],
  ["assignment :=", "DO $$ BEGIN x := 1; END $$; SELECT :v"],
  ["mysql user variable", "SET @x = 1; SELECT @x, @@version, @@session.sql_mode, :p"],
  ["mysql backticks", "SELECT `a:b`, `c?` FROM t WHERE d = :d"],
  ["mysql routine label", "CREATE PROCEDURE p() lbl: BEGIN LEAVE lbl; END"],
  ["mysql loop label", "BEGIN outer_loop: LOOP LEAVE outer_loop; END LOOP outer_loop; END"],
  ["sqlserver temp tables", "SELECT * INTO #tmp FROM t; SELECT * FROM #tmp; DROP TABLE ##g; SELECT @p"],
  ["sqlserver declare", "DECLARE @x INT = 1; SELECT @x, @y"],
  ["sqlserver brackets", "SELECT [a:b], [c?] FROM [t] WHERE d = @d"],
  ["oracle trigger pseudo-records", "CREATE TRIGGER trg BEFORE INSERT ON t FOR EACH ROW BEGIN :new.id := :old.id; :NEW.x := :bind; END;"],
  ["oracle parent pseudo-record", "BEGIN :parent.id := 1; :eventinfo.x := 2; :p := 3; END;"],
  ["postgres trigger NEW", "CREATE FUNCTION f() RETURNS trigger AS $$ BEGIN NEW.id := OLD.id; RETURN NEW; END $$ LANGUAGE plpgsql"],
  ["oracle system names", "SELECT :sysdate, SYSDATE FROM dual WHERE a = :a"],
  ["time literal", "SELECT '12:30:00', TIME '10:15', :t"],
  ["dotted named", "SELECT :a.b, :user.id FROM t"],
  ["unicode named", "SELECT :名前, :naïve, ${ünï} FROM t"],
  ["duckdb struct literal", "SELECT {'a': 1, 'b': :x}, {'k': 'v'} AS s, :y"],
  ["duckdb struct type", "CREATE TABLE t (s STRUCT(a INT, b VARCHAR)); SELECT :p"],
  ["array slice", "SELECT arr[1:2], arr[:3], arr[x:y] FROM t"],
  ["clickhouse map", "SELECT map('a', 1)['a'], {p:String}, :q FROM t"],
  ["braced bad names", "SELECT ${1bad}, #{}, ${ ok }, #{a b}, ${a.b.c}"],
  ["unterminated braces", "SELECT ${open, #{also"],
  ["mybatis foreach", 'SELECT * FROM t WHERE id IN <foreach collection="ids" item="id" open="(" separator="," close=")">#{id}</foreach>'],
  ["mybatis foreach index", "SELECT * FROM t WHERE (a, b) IN <foreach collection='pairs' item='p' index='i' open='(' separator=',' close=')'>(#{p}, #{i})</foreach>"],
  ["mybatis foreach other param", 'SELECT * FROM t WHERE x IN <foreach collection="xs" item="x" open="(" separator=", " close=")">(#{x}, #{tenant})</foreach>'],
  ["mybatis where", "SELECT * FROM t <where> <if test=\"a != null\">AND a = #{a}</if> AND b = #{b} </where>"],
  ["mybatis where empty", "SELECT * FROM t <where></where>"],
  ["question in identifier", "SELECT a?b FROM t"],
  ["colon in url string", "SELECT 'http://x:80/?q=1' AS u, :u"],
  ["named after number", "SELECT 1:2, a:b, :c"],
  ["at in email", "SELECT 'a@b.c', a@b, @c"],
  ["empty", ""],
  ["whitespace", "   \n\t"],
  ["no params", "SELECT 1"],
  ["at set declaration", "@set id = 5;\nSELECT * FROM t WHERE id = @id AND x = :x"],
  ["multi statements", "SELECT :a;\nSELECT :b;\nSELECT ?;"],
];
const DATABASES = [null, "postgres", "mysql", "sqlserver", "oracle", "sqlite", "duckdb", "clickhouse", "jdbc", "dm", "access"];
const SYNTAX_SETS = [null, [], ["positional"], ["named"], ["shell"], ["mybatis"], ["sqlserver"], ["named", "shell", "mybatis"], ["positional", "named", "shell", "mybatis", "sqlserver"]];

const options = (databaseType, enabledSyntaxes) => {
  const o = {};
  if (databaseType) o.databaseType = databaseType;
  if (enabledSyntaxes) o.enabledSyntaxes = enabledSyntaxes;
  return Object.keys(o).length ? o : undefined;
};

function extractFixture() {
  const cases = [];
  for (const [name, sql] of CORPUS) {
    for (const databaseType of DATABASES) {
      for (const enabledSyntaxes of SYNTAX_SETS) {
        // Keep the matrix focused: every database with all syntaxes; every syntax set on three databases.
        if (enabledSyntaxes !== null && databaseType !== null && !["postgres", "mysql", "sqlserver"].includes(databaseType)) continue;
        const r = tryCall(() => sp.extractSqlParameterDescriptors(sql, options(databaseType, enabledSyntaxes)));
        cases.push({ name, sql, ascii: isAscii(sql), databaseType, enabledSyntaxes, ...(r.throws ? { throws: r.throws } : { descriptors: r.result }) });
      }
    }
  }
  return cases;
}

const VALUE_SETS = [
  ["strings", () => ({ kind: "string", value: "O'Brien" })],
  ["empty strings", () => ({ kind: "string", value: "" })],
  ["numbers", () => ({ kind: "number", value: "42" })],
  ["bad numbers", () => ({ kind: "number", value: "4 2; DROP" })],
  ["booleans", () => ({ kind: "boolean", value: "true" })],
  ["boolean words", () => ({ kind: "boolean", value: "yes" })],
  ["nulls", () => ({ kind: "null", value: "NULL" })],
  ["raw", () => ({ kind: "raw", value: "NOW()" })],
  ["list strings", () => ({ kind: "string", value: '["a","b\'c"]' })],
  ["list numbers", () => ({ kind: "number", value: "1, 2,3" })],
  ["empty list", () => ({ kind: "number", value: "" })],
];

function substituteFixture() {
  const cases = [];
  const databases = [null, "postgres", "mysql", "sqlserver", "oracle", "duckdb"];
  for (const [name, sql] of CORPUS) {
    for (const databaseType of databases) {
      const descriptors = sp.extractSqlParameterDescriptors(sql, options(databaseType, null));
      if (!descriptors.length && databaseType !== null) continue;
      for (const [valueSet, make] of VALUE_SETS) {
        const values = Object.fromEntries(descriptors.map((d) => [d.key, make(d)]));
        const r = tryCall(() => sp.substituteSqlParameters(sql, values, options(databaseType, null)));
        cases.push({ name, valueSet, sql, databaseType, enabledSyntaxes: null, values, ...(r.throws ? { throws: r.throws } : { output: r.result }) });
      }
      // Missing values (the dialog's untouched fields).
      const r = tryCall(() => sp.substituteSqlParameters(sql, {}, options(databaseType, null)));
      cases.push({ name, valueSet: "none", sql, databaseType, enabledSyntaxes: null, values: {}, ...(r.throws ? { throws: r.throws } : { output: r.result }) });
    }
    // Restricted syntaxes leave the others untouched.
    for (const enabledSyntaxes of [["named"], ["positional", "sqlserver"], []]) {
      const descriptors = sp.extractSqlParameterDescriptors(sql, { databaseType: "postgres", enabledSyntaxes });
      const values = Object.fromEntries(descriptors.map((d) => [d.key, { kind: "string", value: `v_${d.key}` }]));
      const r = tryCall(() => sp.substituteSqlParameters(sql, values, { databaseType: "postgres", enabledSyntaxes }));
      cases.push({ name, valueSet: "per-key strings", sql, databaseType: "postgres", enabledSyntaxes, values, ...(r.throws ? { throws: r.throws } : { output: r.result }) });
    }
  }
  return cases;
}

function literalFixture() {
  const values = ["", "abc", "O'Brien", "a\\b", "42", "-1.5e3", "0x1F", "4 2", "true", "TRUE", "false", "yes", "1", "0", "NULL", "null", "NOW()", " spaced ", "line\nbreak", "名前", "[1,2]", '["a","b"]'];
  const cases = [];
  for (const kind of ["string", "number", "boolean", "null", "raw"]) for (const value of values) cases.push({ kind, value, ...tryCall(() => sp.sqlParameterLiteral({ kind, value })) });
  return cases;
}

function bracedFixture() {
  const cases = [];
  for (const [sql, starts] of [
    ["SELECT ${a} , #{b.c}, ${ bad name }, ${1x}, #{", [7, 14, 21, 37, 44]],
    ["${x}", [0, 1]],
    ["#{ y }", [0]],
  ]) {
    for (const start of starts) {
      for (const enabledSyntaxes of [null, ["shell"], ["mybatis"]]) cases.push({ sql, start, enabledSyntaxes, result: plain(sp.readSqlBracedParameterAt(sql, start, enabledSyntaxes ? { enabledSyntaxes } : undefined)) });
    }
  }
  return cases;
}

// ---------------------------------------------------------------------------------------------
// @set variables
// ---------------------------------------------------------------------------------------------
const VARIABLE_SQL = [
  "select * from t where id = @id",
  "@set id = 5;\nselect * from t where id = @id",
  "@set client_id = (606,322,634);\nselect * from invoices where client_id in @client_id",
  "@set d = '2026-07-04 00:00:00';\nselect * from t where created_at < @d and x = ${d}",
  "@SET Name = 'x';\nselect @name, @NAME, ${NAME}",
  "-- saved\n@set a=1;\nselect @a",
  "select 1;\n/* c */\n@set a = 2;\nselect @a",
  "select 1\n-- same statement\n@set a = 3;\nselect @a",
  "@set a = 1;\n@set a = 2;\nselect @a",
  "@set a = 'semi;colon';\nselect @a",
  "@set a = 1\nselect @a",
  "@set a = 1;\nselect '@a', \"@a\", /* @a */ @a -- @a",
  "@set a = 1;\nselect @ab, @a_b, @a",
  "@set tbl = users;\nselect * from ${tbl}",
  "@set x = 1;\nselect [@x], @x",
  "@set 名前 = 1;\nselect @名前",
  "@set a = 1; select @a; @set a = 2; select @a",
  "@set empty = ;\nselect @empty",
  "@set a = 1;\nselect @@version, @a",
  "@set a = 1;",
  "",
];

function variablesFixture() {
  const cases = [];
  for (const sql of VARIABLE_SQL) {
    for (const databaseType of [null, "mysql", "sqlserver", "postgres", "sqlite"]) {
      const opts = databaseType ? { databaseType } : {};
      cases.push({ sql, declarationSql: null, databaseType, ...tryCall(() => sv.expandSqlVariables(sql, opts)) });
    }
  }
  // A separately executed statement with the document prefix as declarations.
  for (const [sql, declarationSql] of [
    ["select @a", "@set a = 9;\nselect @a"],
    ["select @a", "@set b = 9;\n"],
    ["@set a = 1;\nselect @a", "@set a = 2;\n@set a = 1;\nselect @a"],
    ["select ${x}", "@set x = 'v';\nselect 1;\n"],
  ]) {
    cases.push({ sql, declarationSql, databaseType: null, ...tryCall(() => sv.expandSqlVariables(sql, { declarationSql })) });
  }
  return cases;
}

// ---------------------------------------------------------------------------------------------
// History (localStorage `dbx-sql-parameter-history`)
// ---------------------------------------------------------------------------------------------
function historyFixture() {
  storage.clear();
  const ops = [];
  const KEY = "dbx-sql-parameter-history";
  const step = (op, ...args) => {
    let result;
    if (op === "set") storage.setItem(KEY, args[0]);
    else if (op === "clear") storage.clear();
    else if (op === "load") result = history.loadSqlParameterHistory(args[0]);
    else if (op === "remember") result = history.rememberSqlParameterValue(args[0], args[1]);
    else if (op === "rememberAll") result = history.rememberSqlParameterValues(args[0]);
    ops.push({ op, args: plain(args), result: plain(result), stored: storage.getItem(KEY) });
  };
  step("load", "id");
  step("remember", "start_date", { kind: "string", value: "2026-01-01" });
  step("remember", "start_date", { kind: "string", value: " 2026-01-02 " });
  step("remember", "START_DATE", { kind: "string", value: "2026-01-01" });
  step("load", " Start_Date ");
  step("remember", "id", { kind: "number", value: "1" });
  step("remember", "id", { kind: "string", value: "1" });
  step("remember", "id", { kind: "number", value: "   " });
  step("remember", "id", { kind: "null", value: "" });
  step("remember", "id", { kind: "null", value: "whatever" });
  for (let i = 0; i < 10; i++) step("remember", "n", { kind: "number", value: String(i) });
  step("load", "n");
  step("rememberAll", { a: { kind: "raw", value: "NOW()" }, b: { kind: "string", value: "" }, A: { kind: "string", value: "x" } });
  step("set", "{oops");
  step("load", "a");
  step("set", JSON.stringify({ version: 2, parameters: { a: [{ kind: "string", value: "x" }] } }));
  step("load", "a");
  step("set", JSON.stringify({ version: 1, parameters: null }));
  step("load", "a");
  step("set", JSON.stringify({ version: 1, parameters: { a: [{ kind: "string", value: "1" }, { kind: "string", value: "2" }, { kind: "string", value: "3" }, { kind: "string", value: "4" }, { kind: "string", value: "5" }, { kind: "string", value: "6" }, { kind: "string", value: "7" }, { kind: "string", value: "8" }, { kind: "string", value: "9" }] } }));
  step("load", "a");
  step("remember", "a", { kind: "string", value: "5" });
  storage.clear();
  return { storageKey: KEY, max: history.MAX_SQL_PARAMETER_HISTORY, ops };
}

// ---------------------------------------------------------------------------------------------
// Execution target, template support, effective database type
// ---------------------------------------------------------------------------------------------
function executionTargetFixture() {
  const candidate = (kind, supportedKinds, from = 0, to = 8) => ({ kind, supportedKinds, label: kind, sql: `SQL ${kind}`, from, to });
  const lists = [
    ["empty", []],
    ["all only", [candidate("all", ["all"])]],
    ["cursor only", [candidate("cursor", ["cursor"])]],
    ["merged", [candidate("all", ["cursor", "all"])]],
    ["distinct", [candidate("cursor", ["cursor"], 0, 4), candidate("all", ["all"], 0, 20)]],
    ["all first", [candidate("all", ["all"]), candidate("cursor", ["cursor"])]],
  ];
  const forMode = [];
  for (const [name, candidates] of lists) {
    for (const mode of ["all", "current"]) {
      for (const executeAllOnBlankLine of [null, false, true]) {
        const result = target.executionCandidateForMode(candidates, mode, executeAllOnBlankLine === null ? undefined : { executeAllOnBlankLine });
        forMode.push({ name, candidates, mode, executeAllOnBlankLine, index: result ? candidates.indexOf(result) : null });
      }
    }
  }
  const resolve = [];
  for (const [fullSql, selectedSql] of [
    ["select 1;\n\nselect 2;", ""],
    ["select 1;\n\nselect 2;", " select 2; "],
    ["select 1;", "   \n"],
    ["select 1;", "/*proxy*/\nSHOW PROXY STATUS"],
    ["", ""],
  ]) {
    for (const opts of [undefined, { mode: "current", cursorPos: 3 }, { mode: "all" }, { mode: "current" }]) resolve.push({ fullSql, selectedSql, options: opts ?? null, sql: target.resolveExecutableSql(fullSql, selectedSql, opts) });
  }
  const snapshots = [
    null,
    "SELECT 1",
    { fullSql: "a", selectedSql: "", cursorPos: 0, selectionFrom: 0, selectionTo: 0 },
    { fullSql: "a", selectedSql: "", cursorPos: 0, selectionFrom: 0 },
    { fullSql: "a", selectedSql: 1, cursorPos: 0, selectionFrom: 0, selectionTo: 0 },
  ].map((value) => ({ value, isSnapshot: target.isSqlExecutionSnapshot(value ?? undefined) }));
  return { forMode, resolve, isSnapshot: snapshots };
}

const CONNECTIONS = [
  { db_type: "postgres" },
  { db_type: "mysql" },
  { db_type: "mysql", driver_profile: "starrocks" },
  { db_type: "mysql", driver_profile: "Doris" },
  { db_type: "mysql", driver_profile: "selectdb" },
  { db_type: "gbase" },
  { db_type: "gbase", driver_profile: "gbase8s" },
  { db_type: "sqlserver" },
  { db_type: "oracle" },
  { db_type: "sqlite" },
  { db_type: "duckdb" },
  { db_type: "redis" },
  { db_type: "mongodb" },
  { db_type: "victoriametrics" },
  { db_type: "meilisearch" },
  { db_type: "elasticsearch" },
  { db_type: "easysearch" },
  { db_type: "clickhouse" },
  { db_type: "jdbc", connection_string: "jdbc:oracle:thin:@//h:1521/S" },
  { db_type: "jdbc", connection_string: "jdbc:postgresql://h/db" },
  { db_type: "jdbc", connection_string: "jdbc:sqlserver://h;databaseName=x" },
  { db_type: "jdbc", connection_string: "jdbc:unknown://h" },
  { db_type: "jdbc" },
];

function templateSupportFixture() {
  const sqls = ["SELECT :a", "GET /index/_search\n{}", "POST _bulk", "PUT /i/_doc/1 {}", "SELECT * FROM idx WHERE a = ?", ""];
  const supports = [{ connection: null, sql: "SELECT :a", supports: exec.supportsSqlTemplateParameters(undefined, "SELECT :a") }];
  for (const connection of CONNECTIONS) for (const sql of sqls) supports.push({ connection, sql, supports: exec.supportsSqlTemplateParameters(connection, sql) });
  supports.push({ connection: { db_type: "postgres" }, sql: null, supports: exec.supportsSqlTemplateParameters({ db_type: "postgres" }) });
  const effective = [{ connection: null, databaseType: jdbc.effectiveDatabaseTypeForConnection(undefined) ?? null }, ...CONNECTIONS.map((connection) => ({ connection, databaseType: jdbc.effectiveDatabaseTypeForConnection(connection) ?? null }))];
  return { supportsTemplateParameters: supports, effectiveDatabaseType: effective };
}

// ---------------------------------------------------------------------------------------------
// useSqlExecution.ts closures, run verbatim: `resolvedExecutableSql` → `prepareSqlParameterDialog`
// ---------------------------------------------------------------------------------------------
const SE_PATH = "composables/useSqlExecution.ts";
const SE_PORTED = ["resolvedExecutableSql", "prepareSqlParameterDialog", "tryExecute", "prepareMultiExecute", "onSqlParametersConfirm", "supportsSqlTemplateParameters"];

async function pipelineFixture() {
  const text = readFileSync(join(SRC, SE_PATH), "utf8");
  // parity-harness `sfcDeclaration` stops at the `}` of a `Promise<{ … }>` return type, so the
  // closures are cut by indentation instead: the formatter keeps the composable's inner functions
  // at two spaces (and `supportsSqlTemplateParameters` at the top level).
  const decl = (name) => {
    const re = new RegExp(`\\n( *)(?:export )?(?:async )?function ${name}\\(`, "g");
    const hits = [...text.matchAll(re)];
    if (hits.length !== 1) throw new Error(`useSqlExecution.ts: expected one function ${name}, found ${hits.length}`);
    const indent = hits[0][1];
    const start = hits[0].index + 1;
    const end = text.indexOf(`\n${indent}}\n`, start);
    if (end < 0) throw new Error(`useSqlExecution.ts: unterminated function ${name}`);
    return text.slice(start, end + indent.length + 2).trimStart();
  };
  const ref = (value) => ({ value });
  const SETTINGS = [
    ["defaults", { sqlVariableSubstitutionEnabled: true, sqlVariableSyntaxOverrides: {} }],
    ["substitution off", { sqlVariableSubstitutionEnabled: false, sqlVariableSyntaxOverrides: {} }],
    ["mysql atSet and named off", { sqlVariableSubstitutionEnabled: true, sqlVariableSyntaxOverrides: { mysql: { atSet: false, named: false } } }],
    ["starrocks shell off (effective type)", { sqlVariableSubstitutionEnabled: true, sqlVariableSyntaxOverrides: { starrocks: { shell: false, atSet: false } } }],
    ["sqlserver positional off", { sqlVariableSubstitutionEnabled: true, sqlVariableSyntaxOverrides: { sqlserver: { positional: false, sqlserver: false } } }],
  ];
  const SOURCES = [
    ["plain string", "SELECT * FROM t WHERE id = :id"],
    ["string with @set", "@set id = 5;\nSELECT * FROM t WHERE id = @id AND x = ${y}"],
    ["string without params", "SELECT 1"],
    ["snapshot, no selection", { fullSql: "SELECT :a;\nSELECT :b;", selectedSql: "", cursorPos: 3, selectionFrom: 3, selectionTo: 3 }],
    ["snapshot, selection with leading space", { fullSql: "@set v = 1;\nSELECT 1;\n  SELECT :b, @v;", selectedSql: "  SELECT :b, @v;", cursorPos: 21, selectionFrom: 21, selectionTo: 37 }],
    ["snapshot, selection without variables", { fullSql: "SELECT 1;\n  SELECT :b;", selectedSql: "  SELECT :b;", cursorPos: 10, selectionFrom: 10, selectionTo: 22 }],
    ["snapshot, declaration after selection", { fullSql: "SELECT @v;\n@set v = 1;", selectedSql: "SELECT @v;", cursorPos: 0, selectionFrom: 0, selectionTo: 10 }],
    ["snapshot, blank selection", { fullSql: "SELECT ?", selectedSql: "   ", cursorPos: 0, selectionFrom: 0, selectionTo: 3 }],
    ["ES REST request", "GET /idx/_search\n{\"query\": {\"term\": {\"a\": \":x\"}}}"],
    ["mixed syntaxes", "SELECT ?, :a, ${b}, #{c}, @d"],
  ];
  const conns = [{ db_type: "postgres" }, { db_type: "mysql" }, { db_type: "mysql", driver_profile: "starrocks" }, { db_type: "sqlserver" }, { db_type: "redis" }, { db_type: "elasticsearch" }, { db_type: "jdbc", connection_string: "jdbc:sqlserver://h;databaseName=x" }];
  const cases = [];
  for (const [settingsName, editorSettings] of SETTINGS) {
    for (const connection of conns) {
      for (const [sourceName, source] of SOURCES) {
        const settingsStore = strict({ editorSettings: strict(editorSettings, "editorSettings") }, "settingsStore stand-in");
        const tab = { id: "tab-1", connectionId: "c1", mode: "query", database: "db" };
        const context = { tabId: "tab-1", connection };
        const dialog = {
          sqlParameterSourceSql: ref(""),
          sqlParameterNames: ref([]),
          sqlParameterDatabaseType: ref(undefined),
          sqlParameterEnabledSyntaxes: ref([]),
          pendingSourceOffset: ref(undefined),
          pendingOpenInNewResultTab: ref(false),
          pendingSqlParameterEditorViewportRequestId: ref(undefined),
          pendingSqlParameterTabId: ref(undefined),
          showSqlParameterDialog: ref(false),
        };
        let continuation;
        const scope = {
          settingsStore,
          resolveSqlVariableSyntaxToggles: vs.resolveSqlVariableSyntaxToggles,
          enabledSqlParameterSyntaxes: vs.enabledSqlParameterSyntaxes,
          effectiveDatabaseTypeForConnection: jdbc.effectiveDatabaseTypeForConnection,
          expandSqlVariables: sv.expandSqlVariables,
          isSqlExecutionSnapshot: target.isSqlExecutionSnapshot,
          resolveExecutableSql: target.resolveExecutableSql,
          extractSqlParameterDescriptors: sp.extractSqlParameterDescriptors,
          deps: strict({ resolveExecutableSql: undefined, executableSql: { value: typeof source === "string" ? source : "" } }, "deps"),
          resolveExecutionTab: () => tab,
          resolveExecutionConnection: () => connection,
          ...dialog,
          get pendingSqlParameterContinuation() {
            return continuation;
          },
          set pendingSqlParameterContinuation(v) {
            continuation = v;
          },
        };
        const resolved = evalSfcDeclaration(decl("resolvedExecutableSql"), "resolvedExecutableSql", scope, "useSqlExecution.ts");
        const prepare = evalSfcDeclaration(decl("prepareSqlParameterDialog"), "prepareSqlParameterDialog", scope, "useSqlExecution.ts");
        const { sql, sourceOffset } = await resolved(source, context);
        const supports = exec.supportsSqlTemplateParameters(connection, sql);
        const opened = supports && sql.trim() ? prepare(sql, sourceOffset, { tabId: "tab-1" }) : false;
        cases.push({
          settings: settingsName,
          editorSettings,
          connection,
          source: sourceName,
          input: source,
          sql,
          sourceOffset: sourceOffset ?? null,
          supportsTemplateParameters: supports,
          dialogOpens: opened,
          dialog: opened ? { sql: dialog.sqlParameterSourceSql.value, parameters: plain(dialog.sqlParameterNames.value), databaseType: dialog.sqlParameterDatabaseType.value ?? null, enabledSyntaxes: [...dialog.sqlParameterEnabledSyntaxes.value], sourceOffset: dialog.pendingSourceOffset.value ?? null } : null,
        });
      }
    }
  }
  return { pipeline: cases, sourceHashes: Object.fromEntries(SE_PORTED.map((n) => [`useSqlExecution.ts#${n}`, sha256(decl(n))])) };
}

// ---------------------------------------------------------------------------------------------
// SqlParameterDialog.vue
// ---------------------------------------------------------------------------------------------
const DIALOG_PATH = "components/editor/SqlParameterDialog.vue";
const DIALOG_FUNCTIONS = ["syntaxLabel", "updateKind", "setAllParametersToRaw", "clearParameterValues", "ignoreParameters", "updateValue", "filteredSqlParameterHistory", "selectHistoryEntry", "execute"];

function dialogFixture() {
  const script = sfcScript(DIALOG_PATH);
  const decl = (name) => sfcDeclaration(script, name, "SqlParameterDialog.vue");
  // The `watch` that seeds the values when the dialog opens is not a declaration: its text is hashed.
  const watchStart = script.indexOf("watch(\n  () => [open.value, props.parameters]");
  const watchEnd = script.indexOf("{ immediate: true },\n);", watchStart);
  if (watchStart < 0 || watchEnd < 0) throw new Error("SqlParameterDialog.vue: the open watch moved");
  const watchText = script.slice(watchStart, watchEnd + "{ immediate: true },\n);".length);
  const syntaxLabelsDecl = decl("syntaxLabels");
  const syntaxLabels = evalSfcDeclaration(syntaxLabelsDecl, "syntaxLabels", {}, "SqlParameterDialog.vue");
  const parameterKinds = evalSfcDeclaration(decl("parameterKinds"), "parameterKinds", {}, "SqlParameterDialog.vue");

  const scenarios = [
    { name: "seed from history then execute", sql: "SELECT * FROM t WHERE id = :id AND name = :name", databaseType: "postgres", history: { id: [{ kind: "number", value: "7" }] }, ops: [["execute"]] },
    { name: "kind changes", sql: "SELECT :a", databaseType: "postgres", ops: [["updateValue", "a", "x"], ["updateKind", "a", "null"], ["updateKind", "a", "string"], ["updateKind", "a", "raw"], ["updateValue", "a", "NOW()"], ["execute"]] },
    { name: "use raw for all then clear", sql: "SELECT :a, ${b}, ?", databaseType: "mysql", ops: [["updateValue", "a", "1"], ["updateValue", "b", "t"], ["setAllParametersToRaw"], ["clearParameterValues"], ["updateValue", "?1", "5"]] },
    { name: "history match adopts kind", sql: "SELECT :d", databaseType: "postgres", history: { d: [{ kind: "raw", value: "CURRENT_DATE" }, { kind: "string", value: "2026-01-01" }] }, ops: [["filter", "d"], ["updateValue", "d", "2026"], ["filter", "d"], ["updateValue", "d", "CURRENT_DATE"], ["updateValue", "d", "current"], ["filter", "d"], ["selectHistory", "d", 1], ["execute"]] },
    { name: "ignore runs the source sql", sql: "SELECT :x", databaseType: "sqlserver", ops: [["updateValue", "x", "1"], ["ignore"]] },
    { name: "foreach collection", sql: 'SELECT * FROM t WHERE id IN <foreach collection="ids" item="id" open="(" separator="," close=")">#{id}</foreach>', databaseType: "mysql", enabledSyntaxes: ["mybatis"], ops: [["updateKind", "ids", "number"], ["updateValue", "ids", "1,2,3"], ["execute"]] },
  ];
  const cases = [];
  for (const scenario of scenarios) {
    storage.clear();
    for (const [name, entries] of Object.entries(scenario.history ?? {})) for (const entry of [...entries].reverse()) history.rememberSqlParameterValue(name, entry);
    const parameters = sp.extractSqlParameterDescriptors(scenario.sql, { databaseType: scenario.databaseType, enabledSyntaxes: scenario.enabledSyntaxes });
    const props = { sql: scenario.sql, parameters, databaseType: scenario.databaseType, enabledSyntaxes: scenario.enabledSyntaxes };
    const values = { value: {} };
    const histories = { value: {} };
    // Open: the watch body (hashed above), applied to the real history module.
    for (const p of parameters) {
      const h = history.loadSqlParameterHistory(p.key);
      histories.value[p.key] = h;
      values.value[p.key] = h[0] ?? { kind: "string", value: "" };
    }
    const open = { value: true };
    const emitted = [];
    const scope = {
      props,
      values,
      histories,
      open,
      activeHistoryName: { value: "" },
      closeHistoryTimer: undefined,
      syntaxLabels,
      emit: (event, payload) => emitted.push({ event, payload }),
      rememberSqlParameterValues: history.rememberSqlParameterValues,
      clearTimeout: () => {},
      resolvedSql: {
        get value() {
          return sp.substituteSqlParameters(props.sql, values.value, { databaseType: props.databaseType, enabledSyntaxes: props.enabledSyntaxes });
        },
      },
    };
    const fns = Object.fromEntries(DIALOG_FUNCTIONS.map((n) => [n, evalSfcDeclaration(decl(n), n, scope, "SqlParameterDialog.vue")]));
    const steps = [{ op: "open", values: plain(values.value), histories: plain(histories.value), resolvedSql: scope.resolvedSql.value, labels: parameters.map((p) => fns.syntaxLabel(p)) }];
    for (const [op, ...args] of scenario.ops) {
      let result = null;
      if (op === "updateValue") fns.updateValue(args[0], args[1]);
      else if (op === "updateKind") fns.updateKind(args[0], args[1]);
      else if (op === "setAllParametersToRaw") fns.setAllParametersToRaw();
      else if (op === "clearParameterValues") fns.clearParameterValues();
      else if (op === "filter") result = plain(fns.filteredSqlParameterHistory(args[0]));
      else if (op === "selectHistory") fns.selectHistoryEntry(args[0], histories.value[args[0]][args[1]]);
      else if (op === "ignore") fns.ignoreParameters();
      else if (op === "execute") fns.execute();
      else throw new Error(`unknown op ${op}`);
      steps.push({ op, args, result, values: plain(values.value), histories: plain(histories.value), resolvedSql: scope.resolvedSql.value, open: open.value, emitted: emitted.splice(0), stored: storage.getItem("dbx-sql-parameter-history") });
    }
    cases.push({ name: scenario.name, sql: scenario.sql, databaseType: scenario.databaseType, enabledSyntaxes: scenario.enabledSyntaxes ?? null, parameters: plain(parameters), steps });
  }
  storage.clear();
  return {
    dialog: { parameterKinds: [...parameterKinds], syntaxLabels: { ...syntaxLabels }, cases },
    dialogSourceHashes: {
      "SqlParameterDialog.vue#openWatch": sha256(watchText),
      "SqlParameterDialog.vue#resolvedSql": sha256(decl("resolvedSql")),
      ...Object.fromEntries(["focusParameterInput", "closeParameterHistory", ...DIALOG_FUNCTIONS].map((n) => [`SqlParameterDialog.vue#${n}`, sha256(decl(n))])),
    },
  };
}

// ---------------------------------------------------------------------------------------------

export async function buildFixture() {
  const harvested = await runSpecs(SPECS, { before: () => storage.clear() });
  // sqlParameterHistory.spec.ts replaces localStorage (vi.stubGlobal); the cases below use a fresh one.
  storage = installLocalStorage();
  const pipeline = await pipelineFixture();
  const dialog = dialogFixture();
  return {
    generatedBy: SCRIPT,
    corpus: CORPUS.map(([name, sql]) => ({ name, sql, ascii: isAscii(sql) })),
    extract: extractFixture(),
    substitute: substituteFixture(),
    literal: literalFixture(),
    braced: bracedFixture(),
    variables: variablesFixture(),
    variableSyntax: {
      keys: [...vs.SQL_VARIABLE_SYNTAX_KEYS],
      tokens: { ...vs.SQL_VARIABLE_SYNTAX_TOKENS },
      defaults: { ...vs.DEFAULT_SQL_VARIABLE_SYNTAX_TOGGLES },
      databaseTypes: [...vs.SQL_VARIABLE_SYNTAX_DATABASE_TYPES],
    },
    history: historyFixture(),
    executionTarget: executionTargetFixture(),
    ...templateSupportFixture(),
    pipeline: pipeline.pipeline,
    dialog: dialog.dialog,
    sourceHashes: { ...pipeline.sourceHashes, ...dialog.dialogSourceHashes },
    harvest: harvested,
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("sql-params-parity.mjs");
if (isMain) writeOrCheck(OUTPUT, await buildFixture(), SCRIPT);
