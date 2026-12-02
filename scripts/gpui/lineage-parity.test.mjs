import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/lineage-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/lineage-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

test("lineage-parity.json has every non-empty section the Rust tests replay", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/lineage-parity.mjs");
  for (const key of ["analyze", "counts", "snippet", "rank", "itemText", "prioritize"]) assert.ok(fixture[key].length > 0, `empty or missing ${key}`);
  assert.ok(fixture.identifier.matrix.length > 0 && fixture.identifier.spec.length > 0, "empty identifier cases");
  assert.ok(fixture.filter.items.length > 0 && fixture.filter.cases.length > 0, "empty filter cases");
  const kinds = new Set(fixture.analyze.flatMap((c) => c.result.items.map((i) => i.kind)));
  for (const kind of ["foreignKey", "viewReference", "historyReference", "sameName"]) assert.ok(kinds.has(kind), `no ${kind} item`);
  const directions = new Set(fixture.analyze.flatMap((c) => c.result.items.map((i) => i.direction)));
  assert.ok(directions.has("incoming") && directions.has("outgoing"));
  assert.ok(fixture.analyze.some((c) => c.result.items.filter((i) => i.kind === "historyReference").length === 20), "no history cap case");
  assert.ok(fixture.analyze.some((c) => c.result.items.filter((i) => i.kind === "sameName").length === 40), "no same-name cap case");
  assert.ok(fixture.snippet.some((c) => /[^\u0000-ÿ]/.test(c.sql) && c.result.length > 0), "no non-ASCII snippet");
  assert.ok(fixture.identifier.matrix.some((c) => c.result) && fixture.identifier.matrix.some((c) => !c.result));
});

test("lineage-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of lineage-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/lineage-parity.mjs"', '"generatedBy": "scripts/gpui/lineage-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
