#!/usr/bin/env node
// Records how Vue's table import rules (lib/table/tableImport.ts) behave, as replayable cases for the
// GPUI import model (crates/dbx-gpui/tests/table_import_parity.rs; plan
// docs/superpowers/plans/2026-11-19-gpui-p3-9-import-transfer.md Task 1):
//
// - importDataTypeForDatabase: the 7 inferred types x every manifest database type plus none.
// - suggestImportTargetDataTypes: 6 fixed row sets x mysql, postgres, sqlite, sqlserver, clickhouse.
// - tableImportProgressPercent: a fixed matrix of 40 progress values.
//
// `undefined` is dropped from objects (a Rust replay reads a missing key as None). A suggestion result is an
// object keyed by column, so the Rust side compares per column in the recorded `columns` order.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/table-import-parity.mjs [--check]
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { ROOT, SRC, importVue, sha256, writeOrCheck } from "./parity-harness.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/table-import-parity.json");
const SCRIPT = "scripts/gpui/table-import-parity.mjs";

const ti = await importVue("lib/table/tableImport.ts");
const manifest = await importVue("lib/database/databaseDriverManifest.ts");

const INFERRED = ["boolean", "integer", "decimal", "date", "timestamp", "json", "text"];
const SUGGEST_TYPES = ["mysql", "postgres", "sqlite", "sqlserver", "clickhouse"];

const ROW_SETS = [
  {
    name: "spec: leading zeros, decimals, timestamps",
    columns: ["id", "code", "amount", "created_at"],
    rows: [
      ["1001", "00123", "12.5", "2026-07-07 08:15:00"],
      ["1002", "00456", "13.75", "2026-07-07 09:15:00"],
    ],
  },
  {
    name: "spec: native JSON values",
    columns: ["id", "active", "amount", "created_at", "notes"],
    rows: [[1001, true, "12.5", "2026-07-07 08:15:00", "invoice"]],
  },
  {
    name: "mixed numbers widen to decimal, whole floats are integers",
    columns: ["a", "b", "c", "d"],
    rows: [
      [1, 2.5, 3.0, "7"],
      [2.25, 3, 4, "8.5"],
      [null, null, 5, "1e3"],
    ],
  },
  {
    name: "dates, timestamps, ISO zones and merges",
    columns: ["d", "ts", "iso", "mix", "slash"],
    rows: [
      ["2026-01-02", "2026-01-02 03:04:05.123", "2026-01-02T03:04:05Z", "2026-01-02", "2026/01/02"],
      ["2026-01-03", "2026-01-03T03:04:05", "2026-01-02T03:04:05+08:00", "2026-01-02 10:00:00", "2026/01/03"],
    ],
  },
  {
    name: "json values, nulls, text and non-finite numbers",
    columns: ["obj", "arr", "empty", "text", "huge", "signed", "dot", "exp"],
    rows: [
      [{ a: 1 }, [1, 2], "", "hello", "1e999", "+12", ".5", "5e3"],
      [{ b: 2 }, [], null, "world", "1", "-7", "1.", "2E-2"],
    ],
  },
  {
    name: "no rows and missing cells",
    columns: ["x", "y"],
    rows: [["1"], []],
  },
];

const PROGRESS = [];
const phases = [undefined, "preparing", "detectingEncoding", "reading", "writing", "finalizing", "done"];
const shapes = [
  { rowsImported: 500, totalRows: 1000, totalRowsExact: true, bytesRead: 50, totalBytes: 100 },
  { rowsImported: 500, totalRows: 0, totalRowsExact: false, bytesRead: 50, totalBytes: 100 },
  { rowsImported: 0, totalRows: 0, totalRowsExact: true, bytesRead: 0, totalBytes: 0 },
  { rowsImported: 1, totalRows: 3, bytesRead: 7, totalBytes: 9 },
];
for (const phase of phases) for (const shape of shapes) PROGRESS.push({ status: "running", phase, ...shape });
for (const status of ["done", "error", "cancelled"]) {
  PROGRESS.push({ status, rowsImported: 1000, totalRows: 1000, totalRowsExact: true });
  PROGRESS.push({ status, phase: "writing", rowsImported: 10, totalRows: 100, totalRowsExact: true });
}
PROGRESS.push({ status: "running", phase: "writing", rowsImported: 1, totalRows: 3, totalRowsExact: true });
PROGRESS.push({ status: "running", phase: "writing", rowsImported: 2000, totalRows: 1000, totalRowsExact: true });
PROGRESS.push({ status: "running", phase: "detectingEncoding", rowsImported: 0, totalRows: 0 });
PROGRESS.push({ status: "running", phase: "writing", rowsImported: 5, totalRows: 0, totalRowsExact: false, totalBytes: 100 });
PROGRESS.push({ status: "running", phase: "finalizing", rowsImported: 5, totalRows: 0, totalRowsExact: false, bytesRead: 100, totalBytes: 100 });
PROGRESS.push({ status: "running", rowsImported: 0, totalRows: 0 });
if (PROGRESS.length !== 40) throw new Error(`expected 40 progress values, got ${PROGRESS.length}`);

export async function buildFixture() {
  const types = manifest.manifestDatabaseTypes();
  const importDataTypeForDatabase = [];
  for (const type of INFERRED) {
    for (const db of [...types, undefined]) importDataTypeForDatabase.push({ type, db, result: ti.importDataTypeForDatabase(type, db) });
  }
  const suggestImportTargetDataTypes = [];
  for (const set of ROW_SETS) {
    for (const db of SUGGEST_TYPES) {
      suggestImportTargetDataTypes.push({ name: set.name, db, columns: set.columns, rows: set.rows, result: ti.suggestImportTargetDataTypes(set.columns, set.rows, db) });
    }
  }
  const tableImportProgressPercent = PROGRESS.map((progress) => ({ progress, percent: ti.tableImportProgressPercent(progress) }));
  return {
    generatedBy: SCRIPT,
    importDataTypeForDatabase,
    suggestImportTargetDataTypes,
    tableImportProgressPercent,
    sourceHashes: { "lib/table/tableImport.ts": sha256(readFileSync(join(SRC, "lib/table/tableImport.ts"), "utf8")) },
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("table-import-parity.mjs");
if (isMain) writeOrCheck(OUTPUT, await buildFixture(), SCRIPT);
