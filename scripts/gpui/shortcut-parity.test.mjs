import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/shortcut-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/shortcut-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

// The keys plan docs/superpowers/plans/2026-11-07-gpui-p2-8-editor-settings.md Task 2 replays.
const KEYS = [
  "platforms",
  "definitions",
  "defaultShortcutSettings",
  "platformDefaults",
  "normalize",
  "normalizeModifierOnly",
  "display",
  "canonicalShortcutKey",
  "codeMirrorKey",
  "conflicts",
  "conflictProbes",
  "eventToShortcut",
  "modifierOnly",
  "matches",
  "zoom",
  "browserReload",
  "sqlShortcutTableToken",
  "sqlShortcutConflicts",
  "sqlShortcutTemplates",
  "enabledSqlShortcutActions",
  "sqlShortcutNormalize",
  "formatterEditorShortcutIds",
  "page",
  "sfcSourceHashes",
  "harvest",
];

test("shortcut-parity.json has every key Task 2 replays", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/shortcut-parity.mjs");
  for (const key of KEYS) assert.ok(key in fixture, `missing ${key}`);
  // Every registry definition, in the order settings-defaults.json mirrors.
  const defaults = JSON.parse(readFileSync(join(root, "crates/dbx-gpui/settings-defaults.json"), "utf8"));
  assert.deepEqual(
    fixture.definitions.map((d) => d.id),
    defaults.shortcutDefinitions.map((d) => d.id),
  );
  for (const platform of ["MacIntel", "Win32"]) {
    assert.ok(fixture.eventToShortcut.filter((c) => c.platform === platform).length >= 80, `${platform}: < 80 key events`);
    assert.ok(fixture.normalize.some((c) => c.platform === platform));
  }
  assert.equal(fixture.formatterEditorShortcutIds.length, 22);
  for (const id of fixture.formatterEditorShortcutIds) assert.ok(fixture.definitions.some((d) => d.id === id), id);
  assert.ok(fixture.harvest.length > 100, `harvest has ${fixture.harvest.length} cases`);
  for (const key of ["recorder", "resetClear", "search", "blockers", "sqlDialog"]) assert.ok(fixture.page[key].length > 0, `page.${key}`);
});

test("shortcut-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of shortcut-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/shortcut-parity.mjs"', '"generatedBy": "scripts/gpui/shortcut-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
