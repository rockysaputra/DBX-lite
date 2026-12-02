import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/diagram-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/diagram-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

const nonEmpty = (value) => (Array.isArray(value) ? value.length > 0 : Object.keys(value).length > 0);

test("diagram-parity.json has every non-empty section the Rust tests replay", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/diagram-parity.mjs");
  for (const key of ["localeCompare", "relationships", "filter", "grid", "joinSql", "storage", "constants", "router", "layout", "export", "sourceHashes"]) assert.ok(nonEmpty(fixture[key]), `empty or missing ${key}`);
  for (const key of ["svg", "formats", "pngScale"]) assert.ok(nonEmpty(fixture.export[key]), `empty or missing export.${key}`);
  for (const key of ["build", "cardinality", "dedupe", "merge"]) assert.ok(fixture.relationships[key].length > 0, `empty relationships.${key}`);
  for (const key of ["effectiveSchemaKey", "positions", "hasUsablePositions"]) assert.ok(fixture.storage[key].length > 0, `empty storage.${key}`);
  assert.ok(fixture.filter.cases.length > 0 && fixture.localeCompare.compare.length > 0 && fixture.localeCompare.asciiSorted.length > 0);
  for (const key of ["scenes", "cases", "pickHandles", "handlesFromWaypoints", "pointAlong", "svgPath", "exportPolyline"]) assert.ok(fixture.router[key].length > 0, `empty router.${key}`);
  for (const key of ["order", "ltr", "reflow", "sizeLayer", "placeLayer"]) assert.ok(fixture.layout[key].length > 0, `empty layout.${key}`);
  assert.ok(fixture.router.cases.some((c) => c.routes.some((r) => r.route)), "no routed case");
  assert.ok(fixture.router.cases.some((c) => c.stored.some((v) => v.aligned)), "no aligned case");
  assert.ok(fixture.relationships.build.some((c) => c.multiSchema && c.result.length > 0), "no multi-schema relationships");
  assert.ok(fixture.relationships.cardinality.some((c) => c.result === "1") && fixture.relationships.cardinality.some((c) => c.result === "N"));
  assert.ok(fixture.joinSql.some((c) => c.result.includes("INNER JOIN")) && fixture.joinSql.some((c) => c.result.includes("Disconnected")));
});

test("diagram-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of diagram-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/diagram-parity.mjs"', '"generatedBy": "scripts/gpui/diagram-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
