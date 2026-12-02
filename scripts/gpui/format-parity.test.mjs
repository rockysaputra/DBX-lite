import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/format-parity.json");
const bundlePath = join(root, "crates/dbx-gpui/assets/sql-format/bundle.js");
const env = { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json" };
const run = (...args) => {
  const against = args.length && !args[args.length - 1].startsWith("--") ? args.pop() : undefined;
  return spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/format-parity.mjs", ...args], { cwd: root, encoding: "utf8", env: against ? { ...env, GPUI_CHECK_AGAINST: against } : env });
};

test("format-parity.json has every section and the plan's case counts", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/format-parity.mjs");
  assert.ok(fixture.format.length >= 400, `format has ${fixture.format.length} cases`);
  assert.ok(fixture.compress.length >= 120, `compress has ${fixture.compress.length} cases`);
  assert.equal(new Set(fixture.format.map((c) => c.dialect)).size, 9);
  assert.equal(new Set(fixture.compress.map((c) => c.dialect)).size, 9);
  for (const key of ["defaults", "noDatabase", "dialects", "structured", "parseConfig", "normalize"]) assert.ok(key in fixture, `missing ${key}`);
  const names = new Set(fixture.format.map((c) => c.name));
  assert.equal(names.size, fixture.format.length, "format case names are unique");
});

test("the option matrix sets every SFC key at each value", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  const seen = new Map();
  for (const c of fixture.format) {
    for (const [key, value] of Object.entries(c.settings ?? {})) {
      if (!seen.has(key)) seen.set(key, new Set());
      seen.get(key).add(JSON.stringify(value));
    }
  }
  for (const [key, value] of Object.entries(fixture.defaults)) {
    assert.ok(seen.has(key), `option ${key} never set`);
    assert.ok(seen.get(key).has(JSON.stringify(value)), `option ${key} never set to its default`);
  }
  assert.deepEqual([...seen.get("keywordCase")].sort(), ['"lower"', '"preserve"', '"upper"']);
});

// The committed bundle is what QuickJS runs; under V8 it must reproduce the Vue modules
// byte for byte, so a Rust-side mismatch can only come from the JS engine.
test("the committed bundle reproduces every fixture case under V8", async () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  const context = vm.createContext({});
  vm.runInContext(readFileSync(bundlePath, "utf8"), context);
  const api = vm.runInContext("DbxSqlFormat", context);
  const outcome = async (fn) => {
    try {
      return { ok: await fn() };
    } catch (error) {
      return { error: { name: error.name, message: error.message, ...(error.detectedType ? { detectedType: error.detectedType } : {}) } };
    }
  };
  for (const c of fixture.format) {
    const actual = await outcome(() => api[c.fn](c.sql, c.dialect, ...(c.settings === undefined ? [] : [c.settings])));
    assert.deepEqual(JSON.parse(JSON.stringify(actual)), c.ok !== undefined ? { ok: c.ok } : { error: c.error }, c.name);
  }
  for (const c of fixture.compress) assert.equal(api.compressSqlText(c.sql, c.dialect), c.ok, c.name);
  for (const c of fixture.structured) assert.deepEqual(JSON.parse(JSON.stringify(api.detectAndFormatStructured(c.text, { indentSize: c.indentSize, useTabs: c.useTabs }))), c.result, c.name);
  for (const c of fixture.parseConfig) assert.deepEqual(JSON.parse(JSON.stringify(api.parseSqlFormatterConfig(c.text))), c.result, c.name);
  for (const c of fixture.normalize) assert.equal(api.serializeSqlFormatterConfig(c.value), c.serialized, c.name);
});

test("format-parity.json matches the Vue formatter (--check)", () => {
  const r = run("--check");
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("an edited format-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/format-parity.mjs"', '"generatedBy": "scripts/gpui/format-parity.mjS"'));
    const r = run("--check", copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("generator output is deterministic", () => {
  const before = readFileSync(fixturePath, "utf8");
  const r = run("--check");
  assert.equal(r.status, 0, r.stdout + r.stderr);
  assert.equal(readFileSync(fixturePath, "utf8"), before);
});
