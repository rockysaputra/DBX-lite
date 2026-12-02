import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/connection-transfer-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/connection-transfer-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

// The keys plan docs/superpowers/plans/2026-11-07-gpui-p2-8-editor-settings.md Task 10 replays.
const KEYS = ["inputs", "crypto", "bundle", "exportDefaults", "snapshot", "parseConfigObject", "selectBundle", "navicat", "dbeaver", "importDetect", "datagrip", "datagripFiles", "datagripKeychainService", "importDispatch", "importFileFilters", "copyConnectionInfo", "visibleDatabases", "visibleSchemaSelection", "visibleSchemasDialog", "tableNameFilter", "tableReferenceDrop", "specCalls", "specSummary", "sourceHashes"];

test("connection-transfer-parity.json has every key Task 10 replays", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/connection-transfer-parity.mjs");
  for (const key of KEYS) assert.ok(key in fixture, `missing ${key}`);
  assert.equal(fixture.crypto.iterations, 100000);
  assert.ok(fixture.crypto.encrypt.length >= 4 && fixture.crypto.randomSample.payload.format === "dbx-encrypted");
  assert.ok(fixture.crypto.wrongPassphrase.every((c) => c.error === "wrong_passphrase"));
  for (const key of ["navicat", "dbeaver", "datagrip"]) assert.ok(fixture[key].some((c) => c.error === null && (c.connections ?? c.result?.connections ?? []).length > 0), `${key} imported nothing`);
  // Synthetic secrets only: every password in the inputs is a fake "test-pass…" value or empty.
  const passwords = [...JSON.stringify(fixture.inputs).matchAll(/"password":"([^"]*)"/g)].map((m) => m[1]);
  assert.ok(passwords.every((p) => p === "" || /test/.test(p)), `non-synthetic password in inputs: ${passwords.join(", ")}`);
});

test("connection-transfer-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of connection-transfer-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/connection-transfer-parity.mjs"', '"generatedBy": "scripts/gpui/connection-transfer-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
