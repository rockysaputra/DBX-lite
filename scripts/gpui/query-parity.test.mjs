import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { evalLocalFunctions, strictScope } from "./source-eval.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const script = "scripts/gpui/query-parity.mjs";
const FIXTURE = join(root, "crates/dbx-gpui/tests/fixtures/query-parity.json");
const env = { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json" };
const run = (...args) => spawnSync(process.execPath, ["--import", "tsx", script, ...args], { cwd: root, encoding: "utf8", env });

test("query-parity.json matches the Vue sources (--check)", () => {
  const r = run("--check");
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("generator output is deterministic and --check catches a one-byte change", () => {
  const dir = mkdtempSync(join(tmpdir(), "dbx-query-parity-"));
  try {
    const [a, b] = [join(dir, "a.json"), join(dir, "b.json")];
    for (const out of [a, b]) {
      const r = run("--out", out);
      assert.equal(r.status, 0, r.stdout + r.stderr);
    }
    const bytes = readFileSync(a);
    assert.ok(bytes.equals(readFileSync(b)), "two runs differ");
    assert.equal(run("--check", "--out", a).status, 0);
    bytes[bytes.length - 3] ^= 1;
    writeFileSync(a, bytes);
    const drift = run("--check", "--out", a);
    assert.equal(drift.status, 1, drift.stdout + drift.stderr);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("the fixture carries every key the P2.4 tasks replay", () => {
  const fixture = JSON.parse(readFileSync(FIXTURE, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/query-parity.mjs");
  const keys = [
    // Task 1
    "statementRanges", "executionCandidates", "resolveExecution", "dangerousSql", "primaryOperation", "activityKind", "metadataRefresh", "requiresDatabase", "queryTimeout", "rowLimits", "incompletePageTotal", "resultSource", "middleEllipsis", "mutation", "productionAssessment",
    // Task 2
    "tabularItems", "summaryItems", "defaultView", "structuredError", "resultModel",
    // Task 4
    "newQueryTarget", "newQueryInitialSql", "tableTemplates", "tabTitle",
    // Task 5
    "toolbarTier",
  ];
  for (const key of keys) assert.ok(Array.isArray(fixture[key]) && fixture[key].length > 0, `missing or empty ${key}`);
  // FB1: five plain runs leave one result and no runs.
  const fb1 = fixture.resultModel.find((s) => s.name === "five plain runs leave one result");
  const last = fb1.steps.at(-1).state;
  assert.deepEqual(last.runs, []);
  assert.deepEqual(last.result.rows, [[5]]);
});

test("evalLocalFunctions resolves siblings first and rejects undeclared names", () => {
  const source = "function a(x: number): number { return b(x) + k; }\nfunction b(x: number) { return x * 2; }\nfunction c() { return missing; }";
  const { fns, texts } = evalLocalFunctions(source, ["a", "b", "c"], { k: 1 }, "t");
  assert.equal(fns.a(2), 5);
  assert.equal(texts.b, "function b(x: number) { return x * 2; }");
  assert.throws(() => fns.c(), /reads "missing"/);
  assert.equal(strictScope({}, "t").Math, Math);
});
