#!/usr/bin/env node
// Records how the Vue query surface splits, picks, guards, labels and keeps query results, as
// replayable cases for the GPUI port (crates/dbx-gpui/tests/query_parity.rs). Every output comes
// from the real modules (paths relative to apps/desktop/src), never a copy:
//
// Task 1 (query::rules)
// - statementRanges / executionCandidates: lib/sql/sqlStatementRanges.ts `splitSqlStatementRanges`,
//   `buildExecutionCandidates`, `supportsExecutionTargetPicker`, `hasMultipleExecutionTargets`.
// - resolveExecution: QueryEditor.vue `requestExecuteFromView` (QE:984-1024) with its helpers
//   `sqlExecutionSnapshotFromView`, `sqlExecutionSnapshotForRange`, `selectedSqlFromView`,
//   `sqlStatementParameterOptions`. They are SFC-local, so their text is pinned in `sourceTexts`
//   and the same text is evaluated (esbuild strips the types) over a fake EditorView, with the
//   real lib functions and DEFAULT_EDITOR_SETTINGS in a strict scope. Then
//   lib/sql/sqlExecutionTarget.ts `resolveExecutableSql` on the emitted snapshot.
// - dangerousSql: composables/useSqlExecution.ts `isDangerousSql`; primaryOperation: its private
//   `primarySqlOperation` (evaluated from the module text, pinned in `sourceTexts`).
// - activityKind (lib/history/historyActivityKind.ts), metadataRefresh (lib/sql/sqlMetadataRefresh.ts),
//   requiresDatabase (useSqlExecution.ts `requiresDatabaseSelection`), queryTimeout
//   (lib/sql/queryTimeout.ts), rowLimits (lib/dataGrid/queryResultRowLimit.ts,
//   paginationPageSize.ts), incompletePageTotal (stores/queryStore.ts private
//   `exactTotalFromIncompletePage`, evaluated), resultSource (lib/sql/queryResultSource.ts and
//   queryStore.ts private `annotateQueryResultSources` / `annotateQueryResultSource`, evaluated),
//   middleEllipsis (lib/tabs/tabPresentation.ts), mutation (lib/database/readOnlyWriteAccess.ts),
//   productionAssessment (lib/database/productionSafety.ts), sqlRisk (lib/sql/sqlRisk.ts).
// Task 2 (query::results, i18n::backend_errors)
// - tabularItems / summaryItems: tabPresentation.ts `tabularResultItems`, `executionSummaryItems`.
// - defaultView: lib/query/queryResultDefaultView.ts. structuredError: i18n/backend-errors.ts
//   `translateBackendError` on structured BackendError values.
// - resultModel: the real Pinia query store (stores/queryStore.ts `executeTabSql`, auto-keep, runs,
//   pins, close/clear, result index) over the fake Tauri backend (scripts/gpui/fake-tauri.mjs).
//   This is the FB1 contract (QS:5633-5725) recorded step by step.
// Task 4 (query::target)
// - newQueryTarget / newQueryInitialSql: lib/sql/newQueryContext.ts. tableTemplates:
//   lib/table/tableSqlTemplates.ts; joinTemplates: lib/export/ddlExport.ts `joinExportedDdls`.
//   tabTitle: tabPresentation.ts `tabDisplayTitle` (query tabs) over the real connection and
//   settings stores. openTarget: lib/connection/connectionOpenTarget.ts.
// Task 5 (query::toolbar)
// - toolbarTier: lib/tabs/editorToolbarLayout.ts `resolveNextEditorToolbarTier`.
//
// Offsets: Vue and dbx-core count UTF-16 code units; the GPUI editor counts UTF-8 bytes. Every
// recorded offset has a `...Bytes` twin (`fromBytes`, `cursorBytes`, ...) for the same position.
// Translations: `t` is stubbed as `key|<json params>` for keys that exist in the English locale and
// as the bare key otherwise (vue-i18n's missing-key result); `english` holds the real English text.
// uuid() is deterministic (`uuid-1`, ... per scenario; crypto.randomUUID is stubbed).
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/query-parity.mjs [--check] [--out <file>]
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { createI18n } from "vue-i18n";
import { compactJson } from "./compact-json.mjs";
import { installFakeTauri, installViteEnv, quietly } from "./fake-tauri.mjs";
import { evalLocalFunctions, scriptOf } from "./source-eval.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const src = join(root, "apps/desktop/src");
export const OUTPUT = join(root, "crates/dbx-gpui/tests/fixtures/query-parity.json");
const GENERATED_BY = "scripts/gpui/query-parity.mjs";

let uuidCounter = 0;
globalThis.crypto.randomUUID = () => `uuid-${++uuidCounter}`;
installViteEnv();
const fake = installFakeTauri();
const NOW = Date.parse("2026-11-07T12:00:00.000Z");

const load = (path) => import(pathToFileURL(join(src, path)).href);
const json = (value) => (value === undefined ? null : JSON.parse(JSON.stringify(value)));
/** UTF-8 byte offset of a UTF-16 offset in `text`. */
const bytes = (text, utf16) => Buffer.byteLength(text.slice(0, utf16), "utf8");
/** Adds `<key>Bytes` next to each listed UTF-16 offset of `range`. */
const withBytes = (text, range, keys = ["from", "to"]) => {
  if (!range) return range;
  const out = { ...range };
  for (const key of keys) if (typeof range[key] === "number") out[`${key}Bytes`] = bytes(text, range[key]);
  return out;
};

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

// ---------- curated SQL documents ----------
const DB_TYPES = ["sqlite", "mysql", "postgres", "sqlserver", "oracle", null];
const COMMON_DOCS = [
  ["one statement", "select 1"],
  ["one statement with semicolon", "select 1;"],
  ["three statements", "select 1;\nselect 2;\nselect 3;"],
  ["trailing statement without semicolon", "select 1;\nselect 2"],
  ["blank line between", "select 1;\n\nselect 2;\n"],
  ["semicolon inside string", "select ';' as a; select 'x;y' as b;"],
  ["comments", "-- first; comment\nselect 1; /* block; comment */ select 2;\n-- tail"],
  ["leading whitespace", "  \n  select 1;\n   select 2;   "],
  ["cjk before cursor", "选择 1;\nselect 2"],
  ["emoji in string", "select '😀' as e;\nselect 2;"],
  ["named result preamble", "-- name: Orders\nselect * from orders;\n-- name: People\nselect * from people;"],
  ["empty", ""],
  ["only whitespace", "  \n\t "],
  ["only comment", "-- nothing here"],
];
const DIALECT_DOCS = {
  mysql: [["delimiter block", "DELIMITER $$\nCREATE PROCEDURE p() BEGIN SELECT 1; SELECT 2; END$$\nDELIMITER ;\nSELECT 3;"], ["hash comment", "# note; here\nselect 1;\nselect 2;"], ["backslash escape", "select 'a\\';b' as x; select 2;"]],
  sqlserver: [["go batches", "select 1\nGO\nselect 2\ngo\nselect 3"], ["go with count", "print 'a'\nGO 2\nselect 1"]],
  postgres: [["dollar body", "create function f() returns int as $$ begin return 1; end; $$ language plpgsql;\nselect f();"], ["psql set", "\\set x 1\nselect :x;\nselect 2;"], ["tagged dollar", "do $body$ begin perform 1; end $body$;\nselect 1;"]],
  oracle: [["plsql block with slash", "begin\n  null;\nend;\n/\nselect 1 from dual;"], ["create procedure", "create or replace procedure p as begin null; end;\n/\nselect 2 from dual"]],
  sqlite: [["trigger body", "create trigger t after insert on a begin select 1; select 2; end;\nselect 3;"]],
};

/** Cursor positions worth testing in `sql`: ends, statement edges and middles, line edges, inside strings. */
function cursorPositions(sql, ranges) {
  const set = new Set([0, sql.length]);
  for (const r of ranges) {
    for (const p of [r.hitFrom, r.from, r.to, Math.floor((r.from + r.to) / 2), r.to + 1]) set.add(p);
  }
  for (let i = 0; i < sql.length; i++) {
    if (sql[i] === "\n") {
      set.add(i);
      set.add(i + 1);
    }
    if (sql[i] === "'") set.add(i + 1);
  }
  // Never split a surrogate pair: the editor cannot place a cursor there.
  return [...set]
    .filter((p) => p >= 0 && p <= sql.length && !(p > 0 && p < sql.length && /[\uDC00-\uDFFF]/.test(sql[p]) && /[\uD800-\uDBFF]/.test(sql[p - 1])))
    .sort((a, b) => a - b);
}

/** A smaller cursor set for resolveExecution: ends, statement start/middle/end, and empty lines. */
function resolvePositions(sql, ranges) {
  const set = new Set([0, sql.length]);
  for (const r of ranges) for (const p of [r.from, Math.floor((r.from + r.to) / 2), r.to]) set.add(p);
  for (let i = 0; i < sql.length; i++) if (sql[i] === "\n" && (i === 0 || sql[i - 1] === "\n")) set.add(i);
  return [...set].filter((p) => p >= 0 && p <= sql.length && !splitsSurrogatePair(sql, p)).sort((a, b) => a - b);
}

const splitsSurrogatePair = (sql, p) => p > 0 && p < sql.length && /[\uDC00-\uDFFF]/.test(sql[p]) && /[\uD800-\uDBFF]/.test(sql[p - 1]);

/** A fake CodeMirror EditorView: just what requestExecuteFromView and its helpers read. */
function fakeView(doc, cursor, selection) {
  const [from, to] = selection ?? [cursor, cursor];
  return {
    focus: () => undefined,
    state: {
      doc: { toString: () => doc, length: doc.length },
      selection: { main: { from, to, head: selection ? to : cursor, anchor: selection ? from : cursor, empty: from === to } },
      sliceDoc: (a, b) => doc.slice(a, b),
    },
  };
}

/** `[{name, dbType, sql, ...case}]` -> `[{name, dbType, sql, cases: [case]}]`, first-seen order (the document is not repeated per case). */
function groupByDocument(list) {
  const groups = new Map();
  for (const { name, dbType, sql, ...rest } of list) {
    const key = JSON.stringify([name, dbType, sql]);
    if (!groups.has(key)) groups.set(key, { name, dbType, sql, cases: [] });
    groups.get(key).cases.push(rest);
  }
  return [...groups.values()];
}

const result = (columns, rows, extra = {}) => ({ columns, rows, affected_rows: 0, execution_time_ms: 3, truncated: false, ...extra });
const summarize = (r) =>
  r
    ? Object.fromEntries(
        Object.entries({ columns: r.columns, rows: r.rows, affected_rows: r.affected_rows, execution_error: r.execution_error, error: r.error, statement_index: r.statement_index, sourceStatement: r.sourceStatement, sourceLabel: r.sourceLabel, sourceFrom: r.sourceFrom, sourceTo: r.sourceTo, messages: r.messages, server_message: r.server_message }).filter(([, v]) => v !== undefined),
      )
    : null;

export async function buildFixture() {
  const ranges = await load("lib/sql/sqlStatementRanges.ts");
  const target = await load("lib/sql/sqlExecutionTarget.ts");
  const sqlExecution = await load("composables/useSqlExecution.ts");
  const activity = await load("lib/history/historyActivityKind.ts");
  const refresh = await load("lib/sql/sqlMetadataRefresh.ts");
  const timeout = await load("lib/sql/queryTimeout.ts");
  const rowLimit = await load("lib/dataGrid/queryResultRowLimit.ts");
  const pageSize = await load("lib/dataGrid/paginationPageSize.ts");
  const source = await load("lib/sql/queryResultSource.ts");
  const presentation = await load("lib/tabs/tabPresentation.ts");
  const defaultView = await load("lib/query/queryResultDefaultView.ts");
  const readOnly = await load("lib/database/readOnlyWriteAccess.ts");
  const production = await load("lib/database/productionSafety.ts");
  const risk = await load("lib/sql/sqlRisk.ts");
  const backendErrors = await load("i18n/backend-errors.ts");
  const newQuery = await load("lib/sql/newQueryContext.ts");
  const openTarget = await load("lib/connection/connectionOpenTarget.ts");
  const templates = await load("lib/table/tableSqlTemplates.ts");
  const ddlExport = await load("lib/export/ddlExport.ts");
  const toolbar = await load("lib/tabs/editorToolbarLayout.ts");
  const variableSyntax = await load("lib/sql/sqlVariableSyntax.ts");
  const sqlCompletionTarget = await load("lib/sql/sqlCompletionLookupTarget.ts");
  const { DEFAULT_EDITOR_SETTINGS } = await load("stores/settingsStore.ts");
  const { default: en } = await load("i18n/locales/en.ts");

  const i18n = createI18n({ legacy: false, locale: "en", fallbackLocale: "en", missingWarn: false, fallbackWarn: false, messages: { en } });
  const english = i18n.global.t;
  const hasKey = (key) => key.split(".").reduce((node, part) => (node && typeof node === "object" ? node[part] : undefined), en) !== undefined;
  const t = (key, params) => (hasKey(key) ? `${key}|${JSON.stringify(params ?? {})}` : key);

  const sourceTexts = {};

  // ---------- statementRanges / executionCandidates ----------
  const statementRanges = [];
  const executionCandidates = [];
  const docsFor = (dbType) => [...COMMON_DOCS, ...(DIALECT_DOCS[dbType] ?? [])];
  for (const dbType of DB_TYPES) {
    for (const [name, sql] of docsFor(dbType)) {
      const split = ranges.splitSqlStatementRanges(sql, dbType ?? undefined);
      statementRanges.push({
        name,
        dbType,
        sql,
        hasMultipleTargets: ranges.hasMultipleExecutionTargets(sql, dbType ?? undefined),
        output: split.map((r) => withBytes(sql, r, ["hitFrom", "from", "to"])),
      });
      for (const cursor of cursorPositions(sql, split)) {
        executionCandidates.push({ name, dbType, sql, cursor, cursorBytes: bytes(sql, cursor), output: ranges.buildExecutionCandidates(sql, cursor, dbType ?? undefined).map((c) => withBytes(sql, c)) });
      }
    }
  }
  const pickerSupport = [...DB_TYPES, "redis", "mongodb", "elasticsearch", "clickhouse", "victoriametrics", "neo4j"].map((dbType) => ({ dbType, output: ranges.supportsExecutionTargetPicker(dbType ?? undefined) }));

  // ---------- resolveExecution (QueryEditor.vue requestExecuteFromView, evaluated) ----------
  const qeScript = scriptOf(join(src, "components/editor/QueryEditor.vue"));
  const qeScope = {
    props: { databaseType: undefined },
    settingsStore: { editorSettings: { ...DEFAULT_EDITOR_SETTINGS } },
    toast: () => undefined,
    t: (key) => key,
    emitExecutionRequest: () => undefined,
    supportsExecutionTargetPicker: ranges.supportsExecutionTargetPicker,
    buildExecutionCandidates: ranges.buildExecutionCandidates,
    hasMultipleExecutionTargets: ranges.hasMultipleExecutionTargets,
    executionCandidateForMode: target.executionCandidateForMode,
    resolveSqlVariableSyntaxToggles: variableSyntax.resolveSqlVariableSyntaxToggles,
    enabledSqlParameterSyntaxes: variableSyntax.enabledSqlParameterSyntaxes,
    closePicker: () => undefined,
    pickerCandidates: { value: [] },
    pickerActiveIndex: { value: 0 },
    pickerAnchor: { value: null },
    pickerVisible: { value: false },
    executionPickerAnchor: () => null,
    setPreviewRange: () => undefined,
  };
  const QE_FUNCTIONS = ["requestExecuteFromView", "selectedSqlFromView", "sqlExecutionSnapshotFromView", "sqlExecutionSnapshotForRange", "sqlStatementParameterOptions"];
  const qe = evalLocalFunctions(qeScript, QE_FUNCTIONS, qeScope, "QueryEditor.vue");
  Object.assign(sourceTexts, Object.fromEntries(Object.entries(qe.texts).map(([k, v]) => [`QueryEditor.vue#${k}`, v])));
  const resolveExecution = [];
  const runResolve = ({ dbType, sql, cursor, selection, executeMode, executeAllOnBlankLine, showExecutionTargetPicker = false, openInNewResultTab = false }) => {
    const events = [];
    qeScope.props.databaseType = dbType ?? undefined;
    qeScope.settingsStore.editorSettings = { ...DEFAULT_EDITOR_SETTINGS, executeMode, executeAllOnBlankLine, showExecutionTargetPicker };
    qeScope.toast = (message, duration) => events.push({ kind: "toast", message, duration });
    qeScope.emitExecutionRequest = (snapshot, newTab) => events.push({ kind: "execute", snapshot, openInNewResultTab: !!newTab });
    qeScope.pickerVisible.value = false;
    qe.fns.requestExecuteFromView(fakeView(sql, cursor, selection), cursor, { openInNewResultTab });
    if (qeScope.pickerVisible.value) events.push({ kind: "picker", candidates: qeScope.pickerCandidates.value.map((c) => withBytes(sql, c)) });
    return events.map((event) =>
      event.kind === "execute"
        ? {
            ...event,
            // fullSql is always the case `sql` (asserted), so it is not repeated.
            snapshot: (({ fullSql, ...rest }) => {
              if (fullSql !== sql) throw new Error("resolveExecution: snapshot fullSql differs from the document");
              return withBytes(sql, rest, ["cursorPos", "selectionFrom", "selectionTo"]);
            })(event.snapshot),
            executableSql: target.resolveExecutableSql(event.snapshot.fullSql, event.snapshot.selectedSql, { mode: executeMode, cursorPos: event.snapshot.cursorPos }),
          }
        : event,
    );
  };
  const RESOLVE_DOCS = ["three statements", "blank line between", "semicolon inside string", "cjk before cursor", "emoji in string", "trailing statement without semicolon", "comments", "empty", "only comment", "delimiter block", "go batches", "dollar body", "plsql block with slash"];
  for (const dbType of [...DB_TYPES, "redis", "mongodb"]) {
    const docs = dbType === "redis" ? [["redis commands", "GET a\n\nSET b 1\n# note"]] : dbType === "mongodb" ? [["mongo commands", "db.a.find()\n\ndb.b.find()"]] : docsFor(dbType).filter(([name]) => RESOLVE_DOCS.includes(name));
    for (const [name, sql] of docs) {
      const split = ranges.splitSqlStatementRanges(sql, dbType ?? undefined);
      for (const cursor of resolvePositions(sql, split)) {
        for (const executeMode of ["current", "all"]) {
          for (const executeAllOnBlankLine of [false, true]) {
            resolveExecution.push({ name, dbType, sql, cursor, cursorBytes: bytes(sql, cursor), selection: null, executeMode, executeAllOnBlankLine, output: runResolve({ dbType, sql, cursor, executeMode, executeAllOnBlankLine }) });
          }
        }
      }
      if (sql.length > 4) {
        for (const selection of [[0, Math.min(8, sql.length)], [2, sql.length], [sql.length - 3, sql.length]]) {
          const fixed = selection.map((p) => (p > 0 && p < sql.length && /[\uDC00-\uDFFF]/.test(sql[p]) ? p + 1 : p));
          resolveExecution.push({ name, dbType, sql, cursor: fixed[1], cursorBytes: bytes(sql, fixed[1]), selection: fixed, selectionBytes: fixed.map((p) => bytes(sql, p)), executeMode: "current", executeAllOnBlankLine: false, output: runResolve({ dbType, sql, cursor: fixed[1], selection: fixed, executeMode: "current", executeAllOnBlankLine: false }) });
        }
      }
    }
  }
  // The picker setting (P2.8) and Mod+\ (bypassPicker is only for the shortcut path; recorded for completeness).
  for (const [dbType, sql, cursor] of [["mysql", "select 1;\nselect 2;", 3], ["postgres", "select 1", 2]]) {
    resolveExecution.push({ name: "picker enabled", dbType, sql, cursor, cursorBytes: bytes(sql, cursor), selection: null, executeMode: "current", executeAllOnBlankLine: false, showExecutionTargetPicker: true, output: runResolve({ dbType, sql, cursor, executeMode: "current", executeAllOnBlankLine: false, showExecutionTargetPicker: true }) });
  }

  // ---------- dangerousSql / primaryOperation / activityKind / mutation / sqlRisk ----------
  const seScript = readFileSync(join(src, "composables/useSqlExecution.ts"), "utf8");
  const se = evalLocalFunctions(seScript, ["primarySqlOperation"], { stripSqlComments: sqlExecution.stripSqlComments }, "useSqlExecution.ts");
  sourceTexts["useSqlExecution.ts#primarySqlOperation"] = se.texts.primarySqlOperation;
  const DANGER_WORDS = ["DROP", "DELETE", "TRUNCATE", "ALTER", "UPDATE", "MERGE", "REPLACE"];
  const SQL_SAMPLES = [
    ...DANGER_WORDS.flatMap((w) => [`${w} x`, `${w.toLowerCase()} x`, `  ${w}\tx`, `-- c\n${w} x`, `/* c */ ${w} x`, `select 1; ${w} x`, `select '${w} x'`, `select 1 -- ${w} x`, `${w}x`]),
    "select 1", "SELECT * FROM t", "insert into t values (1)", "create table t (x int)", "with c as (select 1) select * from c", "with c as (select 1) delete from t",
    "explain select 1", "show tables", "use db", "begin; update t set x = 1; commit;", "call p()", "exec sp_who", "grant select on t to u", "set x = 1", "vacuum", "copy t from stdin",
    "# hash comment\nselect 1", "select 1 # trailing\n; drop table t", "", "   ", ";;", "select ';drop' as x", "update", "RENAME TABLE a TO b", "MERGE INTO t USING s ON 1=1",
  ];
  const dangerousSql = [];
  const primaryOperation = [];
  const activityKind = [];
  const mutation = [];
  const sqlRisk = [];
  for (const sql of SQL_SAMPLES) {
    for (const dbType of [null, "mysql", "postgres", "sqlserver", "elasticsearch"]) dangerousSql.push({ sql, dbType, output: sqlExecution.isDangerousSql(sql, dbType ?? undefined) });
    primaryOperation.push({ sql, output: se.fns.primarySqlOperation(sql) });
    activityKind.push({ sql, output: activity.classifySqlActivityKind(sql) });
    for (const dbType of [null, "mysql", "postgres", "sqlserver", "sqlite", "redis"]) mutation.push({ sql, dbType, output: readOnly.sqlLooksLikeMutation(sql, dbType ?? undefined) });
    for (const dialect of [null, "mysql", "postgres", "sqlserver", "sqlite", "oracle"]) {
      const assessed = risk.classifySqlRisk(sql, dialect ? { dialect } : {});
      sqlRisk.push({ sql, dialect, output: json(assessed) });
    }
  }
  for (const sql of ["GET a", "SET a 1", "FLUSHALL", "KEYS *", "DEL a\nGET b", "  ", "CONFIG SET x y"]) mutation.push({ sql, dbType: "redis", output: readOnly.sqlLooksLikeMutation(sql, "redis") });
  for (const sql of ["DELETE /idx", "POST /idx/_delete_by_query", "GET /idx/_search", "PUT /idx", "DELETE /_search/scroll", "POST /_reindex", "select 1"]) {
    for (const dbType of ["elasticsearch", "meilisearch"]) dangerousSql.push({ sql, dbType, output: sqlExecution.isDangerousSql(sql, dbType) });
  }

  // ---------- metadataRefresh ----------
  const metadataRefresh = [];
  for (const sql of ["select 1", "create table t9(x)", "drop table t", "alter table t add y int", "create database d", "drop schema s", "create schema s", "rename table a to b", "insert into t values (1)", "create index i on t(x)", "use db", "comment on table t is 'x'", "truncate t", "create view v as select 1", "begin; create table a(x); commit;", "create user u", "-- c\ncreate table t(x)", "", "GRANT ALL ON t TO u", "create extension pgcrypto"]) {
    for (const activeSchema of [null, "public"]) metadataRefresh.push({ sql, activeSchema, scope: refresh.sqlMetadataRefreshScope(sql), output: refresh.sqlMetadataRefreshTarget(sql, activeSchema ?? undefined) });
  }

  // ---------- requiresDatabase ----------
  const requiresDatabase = [];
  for (const dbType of ["mysql", "postgres", "sqlite", "sqlserver", "oracle", "clickhouse", "redis", "mongodb", "duckdb", "dameng"]) {
    for (const database of [undefined, "", "db"]) {
      for (const mode of ["query", "data"]) {
        const tab = { id: "tab", mode, connectionId: "c1", database, sql: "select 1" };
        const connection = { id: "c1", name: "C", db_type: dbType, host: "h", port: 1, username: "u", password: "" };
        requiresDatabase.push({ dbType, database: database ?? null, mode, output: sqlExecution.requiresDatabaseSelection(tab, connection, "select 1") });
      }
    }
  }
  requiresDatabase.push({ dbType: null, database: null, mode: "query", noConnection: true, output: sqlExecution.requiresDatabaseSelection({ id: "tab", mode: "query", connectionId: "c1", database: undefined, sql: "" }, undefined) });

  // ---------- queryTimeout ----------
  const queryTimeout = [];
  for (const connection of [null, {}, { query_timeout_secs: 30 }, { query_timeout_secs: 0 }, { query_timeout_secs: -5 }, { query_timeout_secs: "45" }, { query_timeout_secs: 30, query_timeout_inherit: true }, { query_timeout_inherit: true }]) {
    for (const globalSecs of [60, 0, -1, 120]) queryTimeout.push({ fn: "queryTimeoutSecsForConnection", connection, globalSecs, output: timeout.queryTimeoutSecsForConnection(connection, globalSecs) });
  }
  queryTimeout.push({ fn: "queryTimeoutSecsForConnection", connection: {}, globalSecs: null, output: timeout.queryTimeoutSecsForConnection({}) });
  for (const sql of ["select 1", "select 1; select 2; select 3", "update t set x = 1", "insert into t values (1) returning id", "create index concurrently i on t(x)", "with c as (select 1) select * from c", "explain select 1", "show search_path", ""]) {
    for (const dbType of [null, "postgres", "mysql", "sqlserver"]) {
      for (const secs of [0, 10, 30, 60]) queryTimeout.push({ fn: "frontendQueryTimeoutSecsForSql", sql, dbType, secs, output: timeout.frontendQueryTimeoutSecsForSql(sql, dbType ?? undefined, secs) });
    }
  }
  for (const secs of [0, 1, 30, -1, 2147484]) queryTimeout.push({ fn: "frontendQueryTimeoutDelayMs", secs, output: timeout.frontendQueryTimeoutDelayMs(secs) ?? null });
  queryTimeout.push({ fn: "DEFAULT_QUERY_TIMEOUT_SECS", output: timeout.DEFAULT_QUERY_TIMEOUT_SECS });

  // ---------- rowLimits ----------
  const rowLimits = [];
  const VALUES = [100, 1, 0, -1, "500", "abc", 1.7, 3e9, null, true];
  for (const enabled of [true, false, null]) for (const value of VALUES) rowLimits.push({ fn: "effectiveQueryResultMaxRows", enabled, value, output: rowLimit.effectiveQueryResultMaxRows(enabled ?? undefined, value) ?? null });
  for (const value of [...VALUES, 2000000, 1000000, 99.7]) rowLimits.push({ fn: "normalizeResultPageSize", value, output: pageSize.normalizeResultPageSize(value) });
  rowLimits.push({ fn: "normalizeResultPageSize", value: null, missing: true, output: pageSize.normalizeResultPageSize(undefined) });
  for (const value of VALUES) rowLimits.push({ fn: "normalizeQueryResultMaxRows", value, output: rowLimit.normalizeQueryResultMaxRows(value) });
  for (const [limit, offset] of [[100, 0], [100, 50], [100, 990], [1000, 0], [100, 1000], [100, 1200]]) {
    for (const maxRows of [null, 1000, 50]) rowLimits.push({ fn: "limitQueryPagination", limit, offset, maxRows, output: rowLimit.limitQueryPagination({ limit, offset }, maxRows ?? undefined) });
  }
  for (const [offset, rowCount, maxRows] of [[0, 100, 100], [0, 99, 100], [50, 50, 100], [null, 10, null], [0, 0, 0]]) rowLimits.push({ fn: "queryResultLimitReached", offset, rowCount, maxRows, output: rowLimit.queryResultLimitReached(offset ?? undefined, rowCount, maxRows ?? undefined) });
  for (const [total, maxRows] of [[500, 100], [50, 100], [500, null]]) rowLimits.push({ fn: "capQueryResultTotal", total, maxRows, output: rowLimit.capQueryResultTotal(total, maxRows ?? undefined) });
  rowLimits.push({ fn: "constants", output: { DEFAULT_RESULT_PAGE_SIZE: pageSize.DEFAULT_RESULT_PAGE_SIZE, MIN_RESULT_PAGE_SIZE: pageSize.MIN_RESULT_PAGE_SIZE, MAX_RESULT_PAGE_SIZE: pageSize.MAX_RESULT_PAGE_SIZE, DEFAULT_QUERY_RESULT_MAX_ROWS: rowLimit.DEFAULT_QUERY_RESULT_MAX_ROWS, MAX_QUERY_RESULT_MAX_ROWS: rowLimit.MAX_QUERY_RESULT_MAX_ROWS, RESULT_PAGE_SIZE_OPTIONS: pageSize.RESULT_PAGE_SIZE_OPTIONS } });

  // ---------- incompletePageTotal / resultSource (queryStore.ts privates, evaluated) ----------
  const qsScript = readFileSync(join(src, "stores/queryStore.ts"), "utf8");
  const qsPrivate = evalLocalFunctions(
    qsScript,
    ["exactTotalFromIncompletePage", "annotateQueryResultSources", "annotateQueryResultSource"],
    { splitSqlStatementRanges: ranges.splitSqlStatementRanges, queryResultNameFromPreamble: source.queryResultNameFromPreamble, queryResultSourceLabel: source.queryResultSourceLabel, sqlServerUseDatabaseFromStatement: sqlCompletionTarget.sqlServerUseDatabaseFromStatement, Number, Math },
    "queryStore.ts",
  );
  for (const [name, text] of Object.entries(qsPrivate.texts)) sourceTexts[`queryStore.ts#${name}`] = text;
  const incompletePageTotal = [];
  for (const rows of [0, 40, 99, 100, 150]) {
    for (const truncated of [false, true]) {
      for (const hasMore of [null, false, true]) {
        for (const [limit, offset] of [[100, 0], [100, 200], [null, null], [100, null]]) {
          for (const agent of [false, true]) {
            const r = result(["x"], Array.from({ length: rows }, (_, i) => [i]), { truncated, ...(hasMore === null ? {} : { has_more: hasMore }) });
            incompletePageTotal.push({ rows, truncated, hasMore, limit, offset, useAgentResultSession: agent, output: qsPrivate.fns.exactTotalFromIncompletePage(r, limit ?? undefined, offset ?? undefined, agent) ?? null });
          }
        }
      }
    }
  }
  const resultSource = [];
  for (const sql of ["select * from t1", "select * from main.t1", "select a from t1 join t2 on 1=1", "update t set x = 1", "insert into db2.orders values (1)", "delete from s.t where 1=0", "select 1", "with c as (select * from base) select * from c", "select * from [dbo].[Orders]", 'select * from "Public"."Users"', "select * from `shop`.`orders`", "", "  select * from x  ", "select * from (select * from inner_t) q"]) {
    for (const [database, dbType] of [[null, null], ["main", "sqlite"], ["shop", "mysql"], ["app", "postgres"], ["master", "sqlserver"]]) {
      resultSource.push({ fn: "queryResultSourceLabel", sql, database, dbType, output: source.queryResultSourceLabel(sql, { database: database ?? undefined, databaseType: dbType ?? undefined }) ?? null });
    }
  }
  for (const preamble of ["-- name: Orders\n", "-- NAME : Spaced Name  \n", "/* -- name: hidden */\n", "-- name: first\n-- name: second\n", "-- name:\n", "--name:x", "  -- name: indented\n", "-- names: no\n", ""]) {
    resultSource.push({ fn: "queryResultNameFromPreamble", preamble, output: source.queryResultNameFromPreamble(preamble) ?? null });
  }
  for (const [sql, database, dbType, results, sourceOffset] of [
    ["select * from t1;\nselect * from t2;", "main", "sqlite", [result(["a"], [[1]]), result(["b"], [[2]])], 0],
    ["-- name: Orders\nselect * from orders;\nupdate t set x=1;", "shop", "mysql", [result(["id"], []), result([], [], { affected_rows: 2 })], 10],
    ["select 1; select * from t", "app", "postgres", [result(["x"], [[1]], { statement_index: 1 })], undefined],
    ["use other;\nselect * from orders", "master", "sqlserver", [result([], []), result(["id"], [[1]])], 0],
    ["select * from a", "db", null, [result(["x"], []), result(["y"], [])], 5],
  ]) {
    const annotated = qsPrivate.fns.annotateQueryResultSources(structuredClone(results), sql, database, dbType ?? undefined, sourceOffset);
    resultSource.push({ fn: "annotateQueryResultSources", sql, database, dbType, sourceOffset: sourceOffset ?? null, results, output: { results: annotated.results.map(summarize), sqlServerUseDatabase: annotated.sqlServerUseDatabase ?? null } });
  }

  // ---------- middleEllipsis ----------
  const middleEllipsis = [];
  for (const value of ["", "short", "exactly_twenty_four_chr", "exactly_twenty_four_chrs", "a_much_longer_result_label_name", "main.a_very_long_table_name_here", "中文的很长很长很长很长很长很长的表名字"]) {
    for (const maxLength of [24, 10, 4, 3, 1, 0]) middleEllipsis.push({ value, maxLength, output: presentation.middleEllipsis(value, maxLength) });
  }

  // ---------- productionAssessment ----------
  const productionAssessment = [];
  const prodConfigs = [
    ["none", undefined],
    ["plain", { id: "c1", name: "C", db_type: "mysql", host: "h", port: 1, username: "u", password: "" }],
    ["production connection", { id: "c1", name: "C", db_type: "mysql", host: "h", port: 1, username: "u", password: "", is_production: true }],
    ["production database", { id: "c1", name: "C", db_type: "mysql", host: "h", port: 1, username: "u", password: "", production_databases: ["prod", "Other"] }],
    ["postgres production database", { id: "c1", name: "C", db_type: "postgres", host: "h", port: 1, username: "u", password: "", production_databases: ["prod"] }],
    ["sqlserver production database", { id: "c1", name: "C", db_type: "sqlserver", host: "h", port: 1, username: "u", password: "", production_databases: ["prod"] }],
  ];
  const PROD_SQL = ["select 1", "update t set x = 1", "delete from prod.t", "update other.t set x = 1", "insert into `prod`.`t` values (1)", "use prod; delete from t", "drop database prod", "create table prod.t2 (x int)", "delete from t", "select * from prod.t", "truncate table prod.t", 'update "prod"."t" set x = 1', "delete from [prod].[dbo].[t]", "exec('delete from t')", "call prod.p()"];
  for (const [label, config] of prodConfigs) {
    for (const database of [null, "prod", "dev", "PROD"]) {
      productionAssessment.push({ fn: "productionContextForDatabase", config: label, connection: config ?? null, database, output: production.productionContextForDatabase(config, database) });
      for (const sql of PROD_SQL) productionAssessment.push({ fn: "assessProductionSql", config: label, connection: config ?? null, database, sql, output: production.assessProductionSql(sql, config, database) });
    }
  }

  // ---------- Task 2: tabularItems / summaryItems / defaultView / structuredError ----------
  const tabularItems = [];
  for (const [name, results] of [
    ["none", null],
    ["three results, one without columns", [result(["a"], [[1]], { sourceStatement: "select 1", sourceLabel: "main.t1" }), result([], [], { affected_rows: 3, sourceStatement: "update t set x=1" }), result(["b"], [[2]], { sourceStatement: "select 2" })]],
    ["long label", [result(["a"], [], { sourceLabel: "main.a_very_long_table_name_for_chips", sourceStatement: "select * from a_very_long_table_name_for_chips" })]],
    ["error result", [result(["Error"], [["boom"]], { execution_error: true, sourceStatement: "select nope" })]],
    ["empty", []],
  ]) {
    tabularItems.push({ name, results, output: presentation.tabularResultItems(results ?? undefined).map(({ result: _r, ...rest }) => rest) });
  }
  const summaryItems = [];
  const projectSummary = (items) => items.map(({ result: r, ...rest }) => ({ ...rest, hasResult: !!r }));
  for (const [name, tab] of [
    ["single result", { result: result(["a"], [[1], [2]], { execution_time_ms: 7, sourceStatement: "select a" }) }],
    ["results", { results: [result(["a"], [[1]], { statement_index: 0, sourceStatement: "select 1", sourceFrom: 0, sourceTo: 8 }), result([], [], { affected_rows: 4, statement_index: 1, sourceStatement: "update t set x=1" }), result(["Error"], [["syntax error"]], { execution_error: true, statement_index: 2 })] }],
    ["nothing", {}],
    [
      "batch",
      {
        results: [result(["a"], [[1]], { statement_index: 0 }), result([], [], { affected_rows: 2, statement_index: 2 })],
        batchSqlExecution: {
          executionId: "e1",
          total: 5,
          completed: 3,
          items: [
            { statementIndex: 0, sql: "select 1", from: 0, to: 8, status: "success", executionTimeMs: 4 },
            { statementIndex: 1, sql: "select x", from: 10, to: 18, status: "error", error: "no such column: x" },
            { statementIndex: 2, sql: "update t set y=1", from: 20, to: 36, status: "success", affectedRows: 9 },
            { statementIndex: 3, sql: "select 3", from: 38, to: 46, status: "running" },
            { statementIndex: 4, sql: "select 4", from: 48, to: 56, status: "pending" },
          ],
        },
      },
    ],
    ["batch skipped and cancelled", { batchSqlExecution: { executionId: "e2", total: 2, completed: 2, items: [{ statementIndex: 0, sql: "a", from: 0, to: 1, status: "skipped" }, { statementIndex: 1, sql: "b", from: 3, to: 4, status: "cancelled" }] } }],
  ]) {
    summaryItems.push({ name, tab, output: projectSummary(presentation.executionSummaryItems(tab)) });
  }
  const defaultViewCases = [];
  for (const r of [result([], []), result([], [], { messages: [{ severity: "notice", message: "hi" }] }), result([], [], { affected_rows: 1, messages: [{ severity: "info", message: "Records: 1" }] }), result(["a"], [], { messages: [{ message: "x" }] }), result([], [[1]], { messages: [{ message: "x" }] }), result([], [], { messages: [] })]) {
    defaultViewCases.push({ result: r, output: defaultView.defaultViewForResult(r) });
  }
  const structuredError = [];
  const be = (extra) => ({ version: 1, code: "DBX-QUERY-0001", messageKey: "backendErrors.jdbc.sqlFailed", messageParams: { stage: "execute" }, source: "query", operationOutcome: "unknown", ...extra });
  for (const [name, error, fallbackDetail] of [
    ["summary only", be({}), undefined],
    ["legacy key", be({ messageKey: "backendErrors.legacy", messageParams: {}, detail: "driver text" }), undefined],
    ["transaction expired", be({ messageKey: "backendErrors.transaction.sessionExpired", messageParams: { timeoutSecs: 300 } }), undefined],
    ["summary and detail", be({ detail: 'syntax error at or near "selec"' }), undefined],
    ["adapter code", be({ detail: "relation does not exist", diagnostics: { adapterCode: "42P01" } }), undefined],
    ["adapter code without detail", be({ diagnostics: { adapterCode: "42601" } }), undefined],
    ["letter-led adapter code", be({ detail: "table or view does not exist", diagnostics: { adapterCode: "ORA-00942" } }), undefined],
    ["letter-led adapter code without detail", be({ diagnostics: { adapterCode: "ER_PARSE_ERROR" } }), undefined],
    ["invalid adapter code", be({ detail: "x", diagnostics: { adapterCode: "1bad code" } }), undefined],
    ["unknown key", be({ messageKey: "backendErrors.noSuchKeyHere", detail: "raw detail" }), undefined],
    ["params", be({ messageKey: "backendErrors.jdbc.connectionFailed", messageParams: { stage: "connect" }, detail: "refused" }), undefined],
    ["fallback detail", be({}), "driver said no"],
    ["fallback repeats summary", be({ detail: undefined }), "SUMMARY_PLACEHOLDER"],
    ["detail repeats summary", be({ detail: "SUMMARY_PLACEHOLDER" }), undefined],
    ["agent data marker", be({ detail: 'Query failed\nDBX_AGENT_ERROR_DATA: {"code":1}' }), undefined],
    ["wrapped exception", { name: "BackendErrorException", message: "x", backendError: be({ detail: "wrapped" }) }, undefined],
    ["plain string", "no such table: nope", undefined],
    ["plain string known", "Please try again in 42s", undefined],
  ]) {
    const translateWith = (tr) => {
      const summary = tr(error?.messageKey ?? error?.backendError?.messageKey ?? "", error?.messageParams ?? {});
      const fix = (value) => (typeof value === "string" ? value.replace("SUMMARY_PLACEHOLDER", `${summary}\n\nthe original`) : value);
      const e = error && typeof error === "object" && "detail" in error ? { ...error, detail: fix(error.detail) } : error;
      return { input: e, fallbackDetail: fix(fallbackDetail) ?? null, output: backendErrors.translateBackendError(tr, e, fix(fallbackDetail)) };
    };
    const stubbed = translateWith(t);
    const real = translateWith(english);
    structuredError.push({ name, error: stubbed.input, fallbackDetail: stubbed.fallbackDetail, output: stubbed.output, englishError: real.input, englishFallbackDetail: real.fallbackDetail, english: real.output });
  }

  // ---------- Task 4: newQueryTarget / newQueryInitialSql / tableTemplates / tabTitle / openTarget ----------
  const conns = [
    { id: "c1", host: "h", db_type: "mysql", database: "shop" },
    { id: "c2", host: "h", db_type: "postgres", database: "app", default_schema: "public" },
    { id: "c3", host: "/tmp/a.db", db_type: "sqlite" },
    { id: "c4", host: "h", db_type: "sqlserver" },
    { id: "c5", host: "h", db_type: "oracle", database: "" },
  ];
  const newQueryTarget = [];
  for (const [name, input] of [
    ["active tab", { activeTab: { connectionId: "c2", database: "app", schema: "sales" }, connections: conns }],
    ["active tab without database", { activeTab: { connectionId: "c1", database: "" }, connections: conns }],
    ["sidebar preferred", { activeTab: { connectionId: "c1", database: "shop" }, selectedTreeNode: { connectionId: "c2", database: "app", schema: "audit" }, connections: conns, preferredSource: "sidebar" }],
    ["tab preferred over node", { activeTab: { connectionId: "c1", database: "shop" }, selectedTreeNode: { connectionId: "c2", database: "app" }, connections: conns, preferredSource: "tab" }],
    ["node only", { selectedTreeNode: { connectionId: "c4", database: "master" }, connections: conns }],
    ["sqlite namespace", { activeTab: { connectionId: "c3", database: "/tmp/a.db" }, connections: conns }],
    ["sqlite main", { activeTab: { connectionId: "c3", database: "main" }, connections: conns }],
    ["active connection fallback", { activeConnectionId: "c2", connections: conns }],
    ["first connection fallback", { activeConnectionId: "missing", connections: conns }],
    ["unknown tab connection", { activeTab: { connectionId: "zz", database: "x" }, connections: conns }],
    ["object browser schema", { activeTab: { connectionId: "c2", database: "app", objectBrowser: { schema: "ob", catalog: "cat" } }, connections: conns }],
    ["table meta schema", { activeTab: { connectionId: "c2", database: "app", tableMeta: { schema: "tm", catalog: "tc", tableName: "t" } }, connections: conns }],
    ["no connections", { connections: [] }],
  ]) {
    newQueryTarget.push({ name, input, output: newQuery.resolveNewQueryTarget(input) ?? null });
  }
  const newQueryInitialSql = [];
  const tableNode = (connectionId, database, extra = {}) => ({ type: "table", connectionId, database, label: "orders", ...extra });
  for (const [name, input] of [
    ["mysql table node", { selectedTreeNode: tableNode("c1", "shop"), preferredSource: "sidebar", targetConnectionId: "c1", targetDatabase: "shop", databaseType: "mysql" }],
    ["postgres schema table", { selectedTreeNode: tableNode("c2", "app", { schema: "public" }), preferredSource: "sidebar", targetConnectionId: "c2", targetDatabase: "app", databaseType: "postgres" }],
    ["sqlserver", { selectedTreeNode: tableNode("c4", "master", { schema: "dbo" }), preferredSource: "sidebar", targetConnectionId: "c4", targetDatabase: "master", databaseType: "sqlserver" }],
    ["sqlite", { selectedTreeNode: tableNode("c3", "main"), preferredSource: "sidebar", targetConnectionId: "c3", targetDatabase: "main", databaseType: "sqlite" }],
    ["include database name", { selectedTreeNode: tableNode("c1", "shop"), preferredSource: "sidebar", targetConnectionId: "c1", targetDatabase: "shop", databaseType: "mysql", includeDatabaseName: true }],
    ["unquoted", { selectedTreeNode: tableNode("c2", "app", { schema: "public", label: "Order Items" }), preferredSource: "sidebar", targetConnectionId: "c2", targetDatabase: "app", databaseType: "postgres", quoteIdentifiers: false }],
    ["spaces and reserved word", { selectedTreeNode: tableNode("c1", "shop", { label: "order" }), preferredSource: "sidebar", targetConnectionId: "c1", targetDatabase: "shop", databaseType: "mysql" }],
    ["other database", { selectedTreeNode: tableNode("c1", "other"), preferredSource: "sidebar", targetConnectionId: "c1", targetDatabase: "shop", databaseType: "mysql" }],
    ["prefill disabled", { selectedTreeNode: tableNode("c1", "shop"), preferredSource: "sidebar", targetConnectionId: "c1", targetDatabase: "shop", databaseType: "mysql", prefillEnabled: false }],
    ["neo4j", { selectedTreeNode: tableNode("c1", "shop"), preferredSource: "sidebar", targetConnectionId: "c1", targetDatabase: "shop", databaseType: "neo4j" }],
    ["view node", { selectedTreeNode: tableNode("c1", "shop", { type: "view", label: "v_orders" }), preferredSource: "sidebar", targetConnectionId: "c1", targetDatabase: "shop", databaseType: "mysql" }],
    ["database node", { selectedTreeNode: { type: "database", connectionId: "c1", database: "shop", label: "shop" }, preferredSource: "sidebar", targetConnectionId: "c1", targetDatabase: "shop", databaseType: "mysql" }],
    ["data tab", { activeTab: { mode: "data", connectionId: "c2", database: "app", schema: "public", tableMeta: { tableName: "users", schema: "public" }, title: "public.users" }, targetConnectionId: "c2", targetDatabase: "app", databaseType: "postgres" }],
    ["data tab without meta", { activeTab: { mode: "data", connectionId: "c2", database: "app", title: "public.users" }, targetConnectionId: "c2", targetDatabase: "app", databaseType: "postgres" }],
    ["influxdb", { selectedTreeNode: tableNode("c1", "telemetry", { label: "cpu" }), preferredSource: "sidebar", targetConnectionId: "c1", targetDatabase: "telemetry", databaseType: "influxdb" }],
  ]) {
    const full = { prefillEnabled: true, quoteIdentifiers: true, includeDatabaseName: false, ...input };
    newQueryInitialSql.push({ name, input: full, output: newQuery.resolveNewQueryInitialSql(full) ?? null });
  }
  const tableTemplates = [];
  const COLS = [
    { name: "id", data_type: "int", is_nullable: false, column_default: null, is_primary_key: true, extra: null },
    { name: "full name", data_type: "varchar(100)", is_nullable: true, column_default: null, is_primary_key: false, extra: null },
    { name: "order", data_type: "int", is_nullable: true, column_default: "0", is_primary_key: false, extra: null },
  ];
  const BUILDERS = { select: templates.buildTableSelectTemplate, insert: templates.buildTableInsertTemplate, update: templates.buildTableUpdateTemplate, delete: templates.buildTableDeleteTemplate };
  for (const dbType of ["mysql", "postgres", "sqlserver", "sqlite", "oracle", null]) {
    const schema = dbType === "postgres" ? "public" : dbType === "sqlserver" ? "dbo" : dbType === "oracle" ? "HR" : undefined;
    for (const quoteIdentifiers of [true, false]) {
      for (const includeDatabaseName of [false, true]) {
        for (const columns of [COLS, [], undefined]) {
          for (const [kind, build] of Object.entries(BUILDERS)) {
            const options = { databaseType: dbType ?? undefined, schema, database: "shop", includeDatabaseName, quoteIdentifiers, tableName: "order items", columns };
            tableTemplates.push({ kind, options: json(options), output: build(options) });
          }
        }
      }
    }
  }
  const joinTemplates = [[["SELECT 1;"]], [["SELECT * FROM a;", "SELECT * FROM b;"]], [["a", "b", "c"]], [[]], [["x;\n", "  y  "]]].map(([parts]) => ({ parts, output: ddlExport.joinExportedDdls(parts) }));

  const { createPinia, setActivePinia } = await import("pinia");
  const { useConnectionStore } = await load("stores/connectionStore.ts");
  const { useSettingsStore } = await load("stores/settingsStore.ts");
  const { useQueryStore } = await load("stores/queryStore.ts");
  const tabTitle = [];
  {
    const pinia = createPinia();
    setActivePinia(pinia);
    const cs = useConnectionStore(pinia);
    const ss = useSettingsStore(pinia);
    cs.connections.splice(0, cs.connections.length, { id: "c1", name: "Prod MySQL", db_type: "mysql", host: "h", port: 1, username: "u", password: "" }, { id: "c2", name: "Cache", db_type: "redis", host: "h", port: 1, username: "", password: "" }, { id: "c3", name: "JDBC", db_type: "jdbc", host: "", port: 0, username: "", password: "", connection_string: "jdbc:oracle:thin:@//db:1521/ORCLPDB" }, { id: "c4", name: "[Preview] X", db_type: "mysql", host: "h", port: 1, username: "", password: "" });
    for (const compact of [false, true]) {
      ss.editorSettings.compactTabTitle = compact;
      for (const tab of [
        { connectionId: "c1", database: "shop", title: "query_1" },
        { connectionId: "c1", database: "", title: "query_2" },
        { connectionId: "c1", database: "shop", title: "My report", customTitle: true },
        { connectionId: "c1", database: "shop", title: "  ", customTitle: true },
        { connectionId: "c2", database: "3", title: "query_3" },
        { connectionId: "c2", database: "", title: "query_4" },
        { connectionId: "c3", database: "", title: "query_5" },
        { connectionId: "c4", database: "x", title: "preview title" },
        { connectionId: "missing", database: "db", title: "query_6" },
      ]) {
        const full = { id: "t", mode: "query", sql: "", ...tab };
        tabTitle.push({ tab: full, compact, connection: cs.getConfig(tab.connectionId) ? json(cs.getConfig(tab.connectionId)) : null, output: presentation.tabDisplayTitle(full, t), english: presentation.tabDisplayTitle(full, english) });
      }
    }
  }
  const openTargetCases = [];
  for (const connection of [{ db_type: "mysql", database: "shop" }, { db_type: "mysql", database: "" }, { db_type: "postgres" }, { db_type: "sqlite", database: "" }, { db_type: "redis", database: "2" }, { db_type: "mq" }, { db_type: "nacos" }, { db_type: "etcd" }, { db_type: "zookeeper" }, { db_type: "consul" }, { db_type: "oracle", database: "" }]) {
    for (const options of [[], ["a", "b"]]) openTargetCases.push({ connection, databaseOptions: options, output: openTarget.quickConnectionOpenTarget(connection, options) });
  }

  // ---------- Task 5: toolbarTier ----------
  const toolbarTier = [];
  for (const tier of [0, 1, 2, 3]) {
    for (const [availableWidth, contentWidth] of [[1400, 900], [700, 900], [900, 900], [900, 851], [900, 852], [0, 500], [500, 0], [Number.NaN, 1], [1000, 1000.5]]) {
      for (const condensedAtWidth of [undefined, 800, 836, 837]) {
        for (const expandedTierRequiredWidths of [undefined, { 0: 1300, 1: 1000, 2: 800 }, { 1: 840 }]) {
          const input = { tier, availableWidth, contentWidth, condensedAtWidth, expandedTierRequiredWidths };
          toolbarTier.push({ input: { ...input, availableWidth: Number.isNaN(availableWidth) ? "NaN" : availableWidth, condensedAtWidth: condensedAtWidth ?? null, expandedTierRequiredWidths: expandedTierRequiredWidths ?? null }, output: toolbar.resolveNextEditorToolbarTier(input) });
        }
      }
    }
  }
  const toolbarConstants = { EDITOR_TOOLBAR_MAX_TIER: toolbar.EDITOR_TOOLBAR_MAX_TIER, EDITOR_TOOLBAR_STEP_DOWN_SLACK_PX: toolbar.EDITOR_TOOLBAR_STEP_DOWN_SLACK_PX, EDITOR_TOOLBAR_STEP_DOWN_MIN_GROWTH_PX: toolbar.EDITOR_TOOLBAR_STEP_DOWN_MIN_GROWTH_PX };

  // ---------- resultModel: the real query store over the fake backend ----------
  const resultModel = [];
  for (const scenario of resultModelScenarios()) {
    uuidCounter = 0;
    const pinia = createPinia();
    setActivePinia(pinia);
    const cs = useConnectionStore(pinia);
    const ss = useSettingsStore(pinia);
    const qs = useQueryStore(pinia);
    Object.assign(ss.editorSettings, scenario.settings ?? {});
    cs.connections.splice(0, cs.connections.length, { id: "c1", name: "Local", db_type: scenario.dbType ?? "sqlite", host: "/tmp/a.db", port: 0, username: "", password: "" });
    cs.connectedIds.add("c1");
    const queue = [];
    const deferred = new Map();
    // In-memory stand-in for the tab_runtime_cache table (lib/tabs/tabResultCache.ts runtime backend).
    const runtimeCache = new Map();
    fake.serve({
      save_tab_runtime_cache: ({ key, payloadBase64, rowCount, columnCount, ownerId }) => void runtimeCache.set(key, { key, payloadBase64, rowCount, columnCount, ownerId, byteSize: payloadBase64.length, createdAt: NOW }),
      load_tab_runtime_cache: ({ key }) => runtimeCache.get(key) ?? null,
      delete_tab_runtime_cache: ({ key }) => void runtimeCache.delete(key),
      delete_tab_runtime_cache_owner: ({ ownerId }) => {
        for (const [key, entry] of runtimeCache) if (entry.ownerId === ownerId) runtimeCache.delete(key);
      },
      list_tab_runtime_cache_metadata: () => [...runtimeCache.values()].map(({ payloadBase64: _p, ...meta }) => meta),
      prune_tab_runtime_cache: () => ({ deletedEntries: 0, deletedBytes: 0, orphanDeletions: 0, remainingEntries: runtimeCache.size, remainingBytes: 0 }),
      check_connection_health: true,
      prepare_query_pagination_execution_plan: ({ options }) => ({ sqlToExecute: options.sql, pageLimit: options.pagination?.limit, pageOffset: options.pagination?.offset ?? 0, useAgentResultSession: false }),
      analyze_editable_query_editability: { editable: false, reason: "unsupported" },
      cancel_query: () => {
        if (scenario.cancel === "throw") throw { version: 1, code: "DBX-QUERY-0002", messageKey: "backendErrors.jdbc.sqlFailed", messageParams: { stage: "execute" }, source: "query", operationOutcome: "unknown", detail: "cancel failed" };
        return scenario.cancel ?? true;
      },
      close_client_connection_session: null,
      close_result_session: null,
      execute_multi: (args) => {
        const next = queue.shift();
        if (!next) throw new Error("resultModel: execute_multi called with no queued response");
        // dbx-app emits one query-batch-progress event per finished statement (QueryBatchProgress).
        const total = next.results?.length ?? 0;
        if (args.executionId && total > 1 && !next.defer) {
          next.results.forEach((res, index) =>
            fake.emit("query-batch-progress", { executionId: args.executionId, statementIndex: res.statement_index ?? index, completed: index + 1, total, success: res.execution_error !== true, executionTimeMs: res.execution_time_ms, affectedRows: res.affected_rows }),
          );
        }
        if (next.defer) {
          return new Promise((resolve, reject) => deferred.set(next.defer, { resolve: () => resolve(next.results), reject: () => reject(next.error) }));
        }
        if (next.error) throw next.error;
        return next.results;
      },
    });
    fake.takeCalls();
    const tabId = await quietly(() => qs.createTab("c1", "main"));
    const tab = () => qs.tabs.find((x) => x.id === tabId);
    const runs = () => tab()?.resultRuns ?? [];
    const runAt = (index) => runs()[index]?.id;
    const snapshot = () => {
      const current = tab();
      if (!current) return { closed: true };
      return {
        result: summarize(current.result),
        results: current.results ? current.results.map(summarize) : null,
        activeResultIndex: current.activeResultIndex ?? null,
        runs: runs().map((run) => ({ title: run.title, sequence: run.sequence, pinned: run.pinned === true, sql: run.sql, result: summarize(run.result), results: run.results ? run.results.map(summarize) : null, activeResultIndex: run.activeResultIndex ?? null })),
        activeRun: current.activeResultRunId ? runs().findIndex((run) => run.id === current.activeResultRunId) : null,
        autoKeep: current.resultAutoSave === true,
        isExecuting: current.isExecuting === true,
        isCancelling: current.isCancelling === true,
        lastExecutedSql: current.lastExecutedSql ?? null,
        resultBaseSql: current.resultBaseSql ?? null,
      };
    };
    const steps = [];
    const pending = [];
    for (const step of scenario.steps) {
      let returned;
      await withFixedClock(NOW, () =>
        quietly(async () => {
          switch (step.op) {
            case "run":
              for (const response of step.responses ?? [{ results: [result(["x"], [[steps.length + 1]])] }]) queue.push(response);
              if (step.noAwait) pending.push(qs.executeTabSql(tabId, step.sql, step.options).catch(() => undefined));
              else returned = await qs.executeTabSql(tabId, step.sql, step.options).catch((error) => ({ thrown: String(error?.message ?? error) }));
              break;
            case "settle":
              deferred.get(step.defer)?.[step.reject ? "reject" : "resolve"]();
              await Promise.all(pending.splice(0));
              break;
            case "cancel":
              returned = await qs.cancelTabExecution(tabId);
              break;
            case "toggleAutoKeep":
              returned = qs.toggleResultAutoSave(tabId);
              break;
            case "pin":
              returned = qs.toggleResultRunPinned(tabId, runAt(step.run));
              break;
            case "unpinAll":
              returned = qs.unpinAllResultRuns(tabId);
              break;
            case "selectRun":
              returned = await qs.setActiveResultRun(tabId, runAt(step.run));
              break;
            case "removeRun":
              returned = await qs.removeResultRun(tabId, runAt(step.run));
              break;
            case "closeOthers":
              returned = await qs.closeOtherResultRuns(tabId, runAt(step.run));
              break;
            case "closeLeft":
              returned = await qs.closeResultRunsToLeft(tabId, runAt(step.run));
              break;
            case "closeRight":
              returned = await qs.closeResultRunsToRight(tabId, runAt(step.run));
              break;
            case "closeResult":
              returned = await qs.closeQueryResult(tabId);
              break;
            case "clear":
              returned = await qs.clearQueryResults(tabId);
              break;
            case "selectResult":
              returned = qs.setActiveResultIndex(tabId, step.index);
              break;
            default:
              throw new Error(`resultModel: unknown op ${step.op}`);
          }
          for (let i = 0; i < 5; i++) await new Promise((r) => setTimeout(r, 0));
        }),
      );
      const invokes = fake.takeCalls().filter((c) => c.cmd === "execute_multi" || c.cmd === "cancel_query").map((c) => ({ cmd: c.cmd, sql: c.args.sql ?? null }));
      steps.push({ ...step, returned: returned === undefined ? null : json(returned), invokes, state: snapshot() });
    }
    fake.assertNoUnknown(`resultModel ${scenario.name}`);
    resultModel.push({ name: scenario.name, cites: scenario.cites, settings: scenario.settings ?? {}, steps });
  }

  return {
    generatedBy: GENERATED_BY,
    // Task 1
    statementRanges,
    executionCandidates: groupByDocument(executionCandidates),
    pickerSupport,
    resolveExecution: groupByDocument(resolveExecution),
    dangerousSql,
    primaryOperation,
    activityKind,
    metadataRefresh,
    requiresDatabase,
    queryTimeout,
    rowLimits,
    incompletePageTotal,
    resultSource,
    middleEllipsis,
    mutation,
    sqlRisk,
    productionAssessment,
    // Task 2
    tabularItems,
    summaryItems,
    defaultView: defaultViewCases,
    structuredError,
    resultModel,
    // Task 4
    newQueryTarget,
    newQueryInitialSql,
    tableTemplates,
    joinTemplates,
    tabTitle,
    openTarget: openTargetCases,
    // Task 5
    toolbarTier,
    toolbarConstants,
    sourceTexts,
  };
}

/** Scripted query-store sessions. Each `run` queues its execute_multi responses (default: one 1x1 result). */
function resultModelScenarios() {
  const r = (columns, rows, extra = {}) => ({ columns, rows, affected_rows: 0, execution_time_ms: 3, truncated: false, ...extra });
  const one = (value) => ({ results: [r(["x"], [[value]])] });
  const run = (sql, value, extra = {}) => ({ op: "run", sql, responses: [one(value)], ...extra });
  const queryError = { version: 1, code: "DBX-QUERY-0001", messageKey: "backendErrors.jdbc.sqlFailed", messageParams: { stage: "execute" }, source: "query", operationOutcome: "unknown", detail: "no such table: nope" };
  return [
    { name: "five plain runs leave one result", cites: "QS:5633-5725 (FB1)", steps: [1, 2, 3, 4, 5].map((n) => run(`select ${n}`, n)) },
    { name: "auto keep appends runs", cites: "QS:1992-2004, :1898-1962", steps: [run("select 1", 1), { op: "toggleAutoKeep" }, run("select 2", 2), run("select 3", 3), run("select 4", 4), run("select 5", 5)] },
    { name: "auto keep on before the first run", cites: "QS:2057-2066", steps: [{ op: "toggleAutoKeep" }, run("select 1", 1), run("select 2", 2), { op: "toggleAutoKeep" }, run("select 3", 3)] },
    { name: "default auto keep setting", cites: "QS:1035, settingsStore.ts:1060", settings: { defaultAutoKeepResults: true }, steps: [run("select 1", 1), run("select 2", 2)] },
    { name: "run in new result captures previous then new", cites: "QS:5633-5716", steps: [run("select 1", 1), run("select 2", 2, { options: { openInNewResultTab: true } }), run("select 3", 3), run("select 4", 4, { options: { openInNewResultTab: true } })] },
    {
      name: "pinned run is never replaced",
      cites: "QS:5643-5654, :1691",
      steps: [run("select 1", 1), run("select 2", 2, { options: { openInNewResultTab: true } }), { op: "pin", run: 1 }, run("select 3", 3), { op: "selectRun", run: 1 }, { op: "pin", run: 0 }, run("select 4", 4)],
    },
    { name: "error replaces result", cites: "QS:4625-4638, :6820-6870", steps: [run("select 1", 1), { op: "run", sql: "select * from nope", responses: [{ error: queryError }] }, run("select 2", 2)] },
    { name: "error with active pinned run lands in a new run", cites: "QS:6820-6870", steps: [run("select 1", 1), run("select 2", 2, { options: { openInNewResultTab: true } }), { op: "pin", run: 1 }, { op: "pin", run: 0 }, { op: "run", sql: "select * from nope", responses: [{ error: queryError }] }] },
    {
      name: "multi statement result sets",
      cites: "QS:2601-2603, :6660-6690",
      steps: [
        { op: "run", sql: "select 1; update t set x = 1; select 2", responses: [{ results: [r(["a"], [[1]], { statement_index: 0 }), r([], [], { affected_rows: 3, statement_index: 1 }), r(["b"], [[2]], { statement_index: 2 })] }] },
        { op: "selectResult", index: 2 },
        { op: "run", sql: "select 1; select nope; select 3", responses: [{ results: [r(["a"], [[1]], { statement_index: 0 }), r(["Error"], [["no such column"]], { statement_index: 1, execution_error: true }), r(["c"], [[3]], { statement_index: 2 })] }] },
        { op: "run", sql: "update t set x = 1; delete from t", responses: [{ results: [r([], [], { affected_rows: 1, statement_index: 0 }), r([], [], { affected_rows: 2, statement_index: 1 })] }] },
      ],
    },
    {
      name: "close result and clear",
      cites: "QS:1783-1795, :1797-1820",
      steps: [{ op: "clear" }, run("select 1", 1), { op: "closeResult" }, run("select 2", 2), run("select 3", 3, { options: { openInNewResultTab: true } }), { op: "closeResult" }, { op: "clear" }, { op: "clear" }],
    },
    {
      name: "run menu operations",
      cites: "QS:1691-1760, CA:1066-1100",
      steps: [
        { op: "toggleAutoKeep" },
        run("select 1", 1),
        run("select 2", 2),
        run("select 3", 3),
        run("select 4", 4),
        { op: "pin", run: 1 },
        { op: "pin", run: 2 },
        { op: "unpinAll" },
        { op: "unpinAll" },
        { op: "closeRight", run: 2 },
        { op: "closeLeft", run: 1 },
        { op: "selectRun", run: 0 },
        { op: "closeOthers", run: 0 },
        { op: "removeRun", run: 0 },
      ],
    },
    {
      name: "stale execution result is dropped",
      cites: "QS executionId checks (QS:6820-6830)",
      steps: [
        { op: "run", sql: "select 1", responses: [{ defer: "a", results: [r(["x"], [["late"]])] }], noAwait: true },
        run("select 2", 2),
        { op: "settle", defer: "a" },
      ],
    },
    {
      name: "cancel then late ok is ignored",
      cites: "QS:7293-7360, :6834-6838",
      steps: [{ op: "run", sql: "select 1", responses: [{ defer: "slow", results: [r(["x"], [["late"]])] }], noAwait: true }, { op: "cancel" }, { op: "settle", defer: "slow" }],
    },
    {
      name: "cancel then the backend reports the cancellation",
      cites: "QS:7293-7360, :6820-6870",
      steps: [{ op: "run", sql: "select 1", responses: [{ defer: "slow", error: { ...queryError, messageKey: "backendErrors.jdbc.operationCanceled", detail: "canceling statement due to user request" } }], noAwait: true }, { op: "cancel" }, { op: "settle", defer: "slow", reject: true }],
    },
    {
      name: "cancel returning false leaves the executing state",
      cites: "QS:7322-7334",
      cancel: false,
      steps: [{ op: "run", sql: "select 1", responses: [{ defer: "slow", results: [r(["x"], [["late"]])] }], noAwait: true }, { op: "cancel" }, { op: "settle", defer: "slow" }],
    },
    {
      name: "cancel request failure becomes an error result",
      cites: "QS:7336-7352",
      cancel: "throw",
      steps: [{ op: "run", sql: "select 1", responses: [{ defer: "slow", results: [r(["x"], [["late"]])] }], noAwait: true }, { op: "cancel" }, { op: "settle", defer: "slow" }],
    },
    {
      name: "cancelled with retained run restores it",
      cites: "QS:6834-6838",
      steps: [{ op: "toggleAutoKeep" }, run("select 1", 1), { op: "run", sql: "select 2", responses: [{ defer: "slow", results: [r(["x"], [["late"]])] }], noAwait: true }, { op: "cancel" }, { op: "settle", defer: "slow" }],
    },
  ];
}

const isMain = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const outFlag = process.argv.indexOf("--out");
  const output = outFlag >= 0 ? resolve(process.argv[outFlag + 1]) : OUTPUT;
  const text = compactJson(await buildFixture());
  if (process.argv.includes("--check")) {
    const current = existsSync(output) ? readFileSync(output, "utf8") : null;
    if (current !== text) {
      console.error(`${output} is stale or missing.`);
      console.error("Regenerate: TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/query-parity.mjs");
      process.exit(1);
    }
    console.log("query-parity.json is up to date");
  } else {
    writeFileSync(output, text);
    console.log(`wrote ${output}`);
  }
  // The stores keep timers alive; the work is done.
  process.exit(0);
}
