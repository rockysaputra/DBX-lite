import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/table-import-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/table-import-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

test("table-import-parity.json has every section the Rust parity test replays", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/table-import-parity.mjs");
  const inferred = new Set(fixture.importDataTypeForDatabase.map((c) => c.type));
  assert.equal(inferred.size, 7);
  assert.ok(fixture.importDataTypeForDatabase.some((c) => c.db === undefined), "no case without a database type");
  assert.ok(fixture.importDataTypeForDatabase.some((c) => c.db === "sqlserver"));
  assert.equal(fixture.suggestImportTargetDataTypes.length, 30);
  assert.equal(fixture.tableImportProgressPercent.length, 40);
  assert.ok(fixture.tableImportProgressPercent.some((c) => c.percent === 100));
});

test("table-import-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of table-import-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/table-import-parity.mjs"', '"generatedBy": "scripts/gpui/table-import-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
