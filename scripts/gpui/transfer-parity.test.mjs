import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/transfer-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/transfer-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

test("transfer-parity.json has every section the Rust parity test replays", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/transfer-parity.mjs");
  const kinds = fixture.transferObjectKindsForDatabase;
  assert.ok(kinds.some((c) => c.db === undefined && c.result.length === 0), "no case without a database type");
  assert.deepEqual(kinds.find((c) => c.db === "mysql").result, ["TABLE", "VIEW", "PROCEDURE", "FUNCTION", "TRIGGER", "EVENT"]);
  const pair = (a, b) => fixture.crossFamilyTransferableKinds.find((c) => c.a === a && c.b === b).result;
  assert.deepEqual(pair("sqlserver", "oracle"), ["SEQUENCE"]);
  assert.deepEqual(pair("mysql", "postgres"), []);
  assert.ok(fixture.rebuildUnavailableReason.filter((c) => c.content === "dataOnly").every((c) => c.result === "dataOnly"));
  assert.ok(fixture.rebuildUnavailableReason.some((c) => c.target === undefined && c.result === "unsupported"));
  const transfer = fixture.transferDatabaseTypeForConnection;
  assert.ok(transfer.length > 30);
  assert.equal(transfer.find((c) => c.config.driver_profile === "starrocks").result, "mysql");
  assert.equal(transfer.find((c) => c.config.db_type === "gbase" && c.config.driver_profile === "gbase8s").result, "informix");
});

test("transfer-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of transfer-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/transfer-parity.mjs"', '"generatedBy": "scripts/gpui/transfer-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
