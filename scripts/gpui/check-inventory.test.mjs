import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const script = join(dirname(fileURLToPath(import.meta.url)), "check-inventory.mjs");

function fixture(files, inventory = {}) {
  const root = mkdtempSync(join(tmpdir(), "inv-"));
  const src = join(root, "src");
  const inv = join(root, "inv");
  mkdirSync(src, { recursive: true });
  mkdirSync(inv, { recursive: true });
  for (const [rel, body] of Object.entries(files)) {
    const p = join(src, rel);
    mkdirSync(dirname(p), { recursive: true });
    writeFileSync(p, body);
  }
  for (const [rel, body] of Object.entries(inventory)) writeFileSync(join(inv, rel), body);
  return { src, inv };
}

function run({ src, inv }) {
  const r = spawnSync(process.execPath, [script, "--src", src, "--inventory", inv], { encoding: "utf8" });
  return { code: r.status, out: r.stdout + r.stderr };
}

test("reports missing component", () => {
  const r = run(fixture({ "components/a/X.vue": "<template/>" }));
  assert.equal(r.code, 1);
  assert.match(r.out, /components\/a\/X\.vue/);
});

test("ignores excluded areas", () => {
  const r = run(fixture({ "components/mq/Y.vue": "<template/>" }));
  assert.equal(r.code, 0);
  assert.doesNotMatch(r.out, /components\/mq\/Y\.vue/);
});

test("ignores __tests__", () => {
  const r = run(fixture({ "components/a/__tests__/Z.vue": "<template/>" }));
  assert.equal(r.code, 0);
  assert.doesNotMatch(r.out, /Z\.vue/);
});

test("reports missing persisted key", () => {
  const r = run(
    fixture({
      "lib/a.ts": 'export const STORAGE_KEY = "dbx-foo";\n',
      "lib/b.ts": 'const v = localStorage.getItem("dbx-bar");\n',
    }),
  );
  assert.equal(r.code, 1);
  assert.match(r.out, /dbx-foo/);
  assert.match(r.out, /dbx-bar/);
});

test("reports template-literal key by static prefix", () => {
  const r = run(fixture({ "lib/a.ts": "localStorage.setItem(`dbx-pref-${id}`, v);\n" }));
  assert.equal(r.code, 1);
  assert.match(r.out, /dbx-pref-/);
});

test("passes when all listed", () => {
  const r = run(
    fixture(
      {
        "components/a/X.vue": "<template/>",
        "lib/a.ts": 'const STORAGE_KEY = "dbx-foo";\nlocalStorage.removeItem("dbx-bar");\n',
      },
      {
        "shell.md": "### components/a/X.vue\n- Purpose: x\n",
        "persisted-keys.md": "| `dbx-foo` | a |\n| `dbx-bar` | b |\n",
      },
    ),
  );
  assert.equal(r.code, 0, r.out);
});

test("detects safeLocalStorage helpers, sessionStorage and dbx- key constants", () => {
  const r = run(
    fixture({
      "lib/a.ts": 'safeLocalStorageGet("dbx-safe");\nsessionStorage.setItem("dbx-session", "1");\nconst HISTORY_KEY = "dbx-history";\nconst OTHER_KEY = "not-a-dbx-key";\n',
    }),
  );
  assert.equal(r.code, 1);
  for (const key of ["dbx-safe", "dbx-session", "dbx-history"]) assert.match(r.out, new RegExp(key));
  assert.doesNotMatch(r.out, /not-a-dbx-key/);
});

test("component heading must match the path exactly", () => {
  const r = run(fixture({ "components/a/X.vue": "<template/>" }, { "a.md": "### components/a/Xy.vue\n" }));
  assert.equal(r.code, 1);
  assert.match(r.out, /components\/a\/X\.vue/);
});

test("persisted key that is only a prefix of a documented key is reported", () => {
  const r = run(
    fixture(
      { "lib/a.ts": 'const STORAGE_KEY = "dbx-foo";\n' },
      { "persisted-keys.md": "| `dbx-foo-bar` | a |\n" },
    ),
  );
  assert.equal(r.code, 1);
  assert.match(r.out, /dbx-foo/);
});

test("prefix key documented in backticks passes", () => {
  const r = run(
    fixture(
      { "lib/a.ts": "localStorage.setItem(`dbx-pref-${id}`, v);\n" },
      { "persisted-keys.md": "| `dbx-pref-<id>` and `dbx-pref-` | a |\n" },
    ),
  );
  assert.equal(r.code, 0, r.out);
});

test("README.md headings are not counted as documented components", () => {
  const r = run(fixture({ "components/a/X.vue": "<template/>" }, { "README.md": "### components/a/X.vue\n" }));
  assert.equal(r.code, 1);
  assert.match(r.out, /components\/a\/X\.vue/);
});
