import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const script = "scripts/gpui/connection-profiles.mjs";
const env = { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json" };
const run = (...args) => spawnSync(process.execPath, ["--import", "tsx", script, ...args], { cwd: root, encoding: "utf8", env });

function files(dir) {
  const out = new Map();
  const walk = (d) => {
    for (const name of readdirSync(d)) {
      const p = join(d, name);
      if (statSync(p).isDirectory()) walk(p);
      else out.set(relative(dir, p), readFileSync(p));
    }
  };
  walk(dir);
  return out;
}

test("committed connection profiles and database icons are up to date (--check)", () => {
  const r = run("--check");
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("generator output is deterministic and --check catches a one-byte change", () => {
  const a = mkdtempSync(join(tmpdir(), "dbx-profiles-a-"));
  const b = mkdtempSync(join(tmpdir(), "dbx-profiles-b-"));
  try {
    for (const out of [a, b]) {
      const r = run("--out", out);
      assert.equal(r.status, 0, r.stdout + r.stderr);
    }
    const first = files(a);
    const second = files(b);
    assert.ok(first.size > 50, `suspiciously few generated files: ${first.size}`);
    assert.deepEqual([...first.keys()].sort(), [...second.keys()].sort());
    for (const [path, bytes] of first) assert.ok(bytes.equals(second.get(path)), `${path} differs between runs`);

    assert.equal(run("--check", "--out", a).status, 0);
    const generated = join(a, "crates/dbx-gpui/src/connections/profiles_generated.rs");
    const bytes = readFileSync(generated);
    bytes[bytes.length - 2] ^= 1;
    writeFileSync(generated, bytes);
    const drift = run("--check", "--out", a);
    assert.equal(drift.status, 1, drift.stdout + drift.stderr);
    assert.match(drift.stderr, /profiles_generated\.rs/);
  } finally {
    rmSync(a, { recursive: true, force: true });
    rmSync(b, { recursive: true, force: true });
  }
});
