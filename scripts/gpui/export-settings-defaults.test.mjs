import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { diffPaths } from "./export-settings-defaults.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");

test("settings-defaults.json matches settingsStore.ts (--check)", () => {
  const r = spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/export-settings-defaults.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json" },
  });
  assert.equal(r.status, 0, r.stdout + r.stderr);
  // The diff helper behind the stale-file message.
  assert.deepEqual(diffPaths({ a: { b: 1, c: [1, 2] } }, { a: { b: 2, c: [1, 3] } }), ["a.b", "a.c[1]"]);
  assert.deepEqual(diffPaths({ a: 1 }, { a: 1 }), []);
});
