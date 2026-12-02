import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/explain-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/explain-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

// The sections the explain tests (P4.1 Tasks 2, 3, 4, 7 and 8) replay.
const SECTIONS = ["parse", "oracle", "sqlserverResult", "mysqlCompat", "flatten", "canvas", "harvest"];
const CANVAS_KEYS = ["categorize", "parsePlanNumber", "extractActualRows", "buildPlanCanvas", "heatLevel", "edgeStrokeWidth", "formatPlanRows", "costPercent", "rowMismatch", "tableCellText"];
const SPECS = ["postgresExplainPlan.spec.ts", "sqlserverExplainPlan.spec.ts", "sqlserverActualPlan.spec.ts", "oracleExplainPlan.spec.ts", "planCanvas.spec.ts"];

test("explain-parity.json has every non-empty section the Rust tests replay", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/explain-parity.mjs");
  for (const key of SECTIONS) assert.ok(Array.isArray(fixture[key]) ? fixture[key].length > 0 : Object.keys(fixture[key]).length > 0, `empty or missing ${key}`);
  for (const key of CANVAS_KEYS) assert.ok(fixture.canvas[key].length > 0, `empty canvas.${key}`);
  for (const spec of SPECS) assert.ok(fixture.harvest.some((c) => c.test.startsWith(spec) || c.test.includes(`/${spec}`)), `no harvested case from ${spec}`);
  for (const type of ["postgres", "mysql", "sqlserver"]) assert.ok(fixture.parse.some((c) => c.databaseType === type && c.nodes?.length), `no ${type} parse record`);
  assert.ok(fixture.parse.some((c) => c.error), "no recorded parse error");
  assert.ok(fixture.mysqlCompat.some((c) => c.hint) && fixture.mysqlCompat.some((c) => !c.hint));
});

test("explain-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of explain-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/explain-parity.mjs"', '"generatedBy": "scripts/gpui/explain-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
