import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/sql-params-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/sql-params-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

// The keys plan docs/superpowers/plans/2026-11-07-gpui-p2-8-editor-settings.md Task 8 replays.
const KEYS = ["corpus", "extract", "substitute", "literal", "braced", "variables", "variableSyntax", "history", "executionTarget", "supportsTemplateParameters", "effectiveDatabaseType", "pipeline", "dialog", "sourceHashes", "harvest"];
const SPECS = ["sqlParameters.spec.ts", "sqlVariables.spec.ts", "sqlVariableSyntax.spec.ts", "sqlExecutionTarget.spec.ts", "sqlParameterHistory.spec.ts"];

test("sql-params-parity.json has every key Task 8 replays", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/sql-params-parity.mjs");
  for (const key of KEYS) assert.ok(key in fixture, `missing ${key}`);
  // Every Vue spec contributed cases.
  for (const spec of SPECS) assert.ok(fixture.harvest.some((c) => c.test.startsWith(`sql/${spec} > `)), `no harvested case from ${spec}`);
  // Trigger pseudo-records per dialect, all five syntaxes, and every value kind.
  assert.ok(fixture.extract.some((c) => c.name === "oracle trigger pseudo-records" && c.databaseType === "oracle"));
  for (const syntax of ["positional", "named", "shell", "mybatis", "sqlserver"]) assert.ok(fixture.extract.some((c) => c.descriptors?.some((d) => d.syntax === syntax)), syntax);
  for (const kind of ["string", "number", "boolean", "null", "raw"]) assert.ok(fixture.literal.some((c) => c.kind === kind), kind);
  assert.ok(fixture.pipeline.some((c) => c.dialogOpens) && fixture.pipeline.some((c) => !c.dialogOpens));
});

test("sql-params-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of sql-params-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/sql-params-parity.mjs"', '"generatedBy": "scripts/gpui/sql-params-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
