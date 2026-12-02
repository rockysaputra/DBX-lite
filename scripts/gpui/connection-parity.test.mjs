import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { extractCallAt, extractDeclaration } from "./connection-parity.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const script = "scripts/gpui/connection-parity.mjs";
const env = { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json" };
const run = (...args) => spawnSync(process.execPath, ["--import", "tsx", script, ...args], { cwd: root, encoding: "utf8", env });

test("connection-parity.json matches the Vue helpers (--check)", () => {
  const r = run("--check");
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("generator output is deterministic and --check catches a one-byte change", () => {
  const dir = mkdtempSync(join(tmpdir(), "dbx-connection-parity-"));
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

test("extractDeclaration returns whole functions and const statements", () => {
  const source = [
    "const a = new Set([\"x\", \"y;\"]);",
    "function f(v: string): string {",
    "  // } not the end",
    "  if (v) { return `${v}}`; }",
    "  return '{';",
    "}",
    "const b = 1;",
  ].join("\n");
  assert.equal(extractDeclaration(source, "a"), 'const a = new Set(["x", "y;"]);');
  assert.equal(extractDeclaration(source, "f"), source.split("\n").slice(1, 6).join("\n"));
  assert.throws(() => extractDeclaration(source, "missing"), /expected one declaration/);
});

test("extractCallAt returns a whole call with its semicolon", () => {
  const source = 'x();\nwatch(\n  [() => a, b],\n  ([c]) => { if (c) f(")"); },\n  { immediate: true },\n);\nconst z = 1;';
  const start = source.indexOf("watch(");
  assert.equal(extractCallAt(source, start), source.slice(start, source.indexOf("\nconst z")));
});
