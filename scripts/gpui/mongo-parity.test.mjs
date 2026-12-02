import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/mongo-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/mongo-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

// The sections crates/dbx-gpui/tests/document_logic.rs replays (later P5.5 tasks append more).
const SECTIONS = ["totals", "values", "provider", "queryInput", "statePayloads", "gridRows"];

test("mongo-parity.json has every non-empty section the Rust tests replay", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/mongo-parity.mjs");
  for (const key of SECTIONS) assert.ok(Array.isArray(fixture[key]) ? fixture[key].length > 0 : Object.keys(fixture[key]).length > 0, `empty or missing ${key}`);
  for (const key of ["harvest", "clamp", "resolve", "next"]) assert.ok(fixture.totals[key].length > 0, `empty totals.${key}`);
  assert.ok(fixture.totals.harvest.some((c) => c.fn === "clampDocumentPage"), "no harvested clampDocumentPage case");
  assert.ok(fixture.totals.harvest.some((c) => c.fn === "isSameDocumentQueryTotalCountRequest"));
  assert.ok(fixture.totals.clamp.length >= 20);
  assert.ok(fixture.values.length >= 80, `only ${fixture.values.length} values cases`);
  assert.ok(fixture.queryInput.filter.length >= 40 && fixture.queryInput.sort.length > 0);
  assert.ok(fixture.queryInput.filter.some((c) => c.error) && fixture.queryInput.filter.some((c) => c.ok));
  for (const key of ["values", "provider", "queryInput"]) assert.ok(Array.isArray(fixture.knownDivergences[key]), `no knownDivergences.${key}`);
});

test("the values corpus names the branches the plan lists", () => {
  const { values } = JSON.parse(readFileSync(fixturePath, "utf8"));
  const parsed = new Map(values.filter((c) => c.fn === "parseMongoDocumentInputValue").map((c) => [JSON.stringify(c.args[0]), c.result]));
  assert.equal(parsed.get('"NULL"'), null);
  assert.equal(parsed.get('" true "'), true);
  assert.deepEqual(parsed.get('"NumberLong(\\"9007199254740993\\")"'), { $numberLong: "9007199254740993" });
  assert.deepEqual(parsed.get('"9007199254740993"'), { $numberLong: "9007199254740993" });
  assert.equal(parsed.get('"1.10"'), 1.1);
  assert.equal(parsed.get('"[1,"'), "[1,");
});

test("mongo-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of mongo-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/mongo-parity.mjs"', '"generatedBy": "scripts/gpui/mongo-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
