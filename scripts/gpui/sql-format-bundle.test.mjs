import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";
import { buildBundle, GLOBAL_NAME, OUTPUT } from "./sql-format-bundle.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const runCheck = (against) => spawnSync(process.execPath, ["scripts/gpui/sql-format-bundle.mjs", "--check"], { cwd: root, encoding: "utf8", env: against ? { ...process.env, GPUI_CHECK_AGAINST: against } : process.env });

test("bundle output is deterministic", async () => {
  const first = await buildBundle();
  const second = await buildBundle();
  assert.equal(first.text, second.text);
  assert.equal(first.formatterVersion, "15.8.0");
  for (const source of ["apps/desktop/src/lib/sql/sqlFormatter.ts", "apps/desktop/src/lib/sql/sqlFormatterConfig.ts", "apps/desktop/src/lib/sql/autoFormat.ts"]) {
    assert.ok(first.sources.includes(source), `missing ${source}`);
  }
});

test("bundle header names the generator, the sql-formatter version and the body hash", () => {
  const text = readFileSync(OUTPUT, "utf8");
  assert.match(text, /^\/\/ generatedBy: scripts\/gpui\/sql-format-bundle\.mjs/);
  assert.match(text, /\n\/\/ sql-formatter: 15\.8\.0\n/);
  assert.match(text, /\n\/\/ bundleSha256: [0-9a-f]{64}\n/);
});

test("bundle exposes the engine API on one global object", () => {
  const context = vm.createContext({});
  vm.runInContext(readFileSync(OUTPUT, "utf8"), context);
  const api = vm.runInContext(GLOBAL_NAME, context);
  for (const name of ["formatSqlText", "formatSqlForEditing", "formatSqlForDisplay", "compressSqlText", "detectAndFormatStructured", "normalizeSqlFormatterSettings", "parseSqlFormatterConfig", "serializeSqlFormatterConfig"]) {
    assert.equal(typeof api[name], "function", name);
  }
  assert.equal(api.compressSqlText("SELECT  1\n FROM t", "generic"), "SELECT 1 FROM t");
});

test("bundle_matches_committed_source: bundle.js matches its sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit to bundle.js fails --check", () => {
  const original = readFileSync(OUTPUT, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace("var DbxSqlFormat", "var DbxSqlFormaT"));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
