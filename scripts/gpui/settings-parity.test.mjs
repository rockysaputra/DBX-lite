import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/settings-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/settings-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

// The keys plan docs/superpowers/plans/2026-11-07-gpui-p2-8-editor-settings.md replays
// (Task 1, plus fontOptions / zoom for Task 3 and sqlVariableSyntax for Task 4).
const KEYS = {
  task1: ["platform", "defaults", "normalize", "desktopDefaults", "desktopNormalize", "duckDbWorkerMaxProcesses", "bounds", "draftKeys", "draftFromDefaults", "draftPatch", "draftPatchFromSettings", "confirmClose", "pageSizeDraft", "queryResultMaxRowsDraft", "resetDefaults", "settingsTabsWithApplyFooter", "fieldHelpers", "datePicker", "sfcSourceHashes", "harvest"],
  task3: ["fontOptions", "zoom", "uiScaleOptions"],
  task4: ["sqlVariableSyntax"],
};

test("settings-parity.json has every key the plan tasks replay", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/settings-parity.mjs");
  for (const [task, keys] of Object.entries(KEYS)) for (const key of keys) assert.ok(key in fixture, `${task}: missing ${key}`);
  // ≥ 5 normalisation cases for every editor key on the Navigation and Data tabs (Task 1).
  for (const tab of ["navigation", "data"]) {
    for (const entry of fixture.resetDefaults[tab].filter((e) => e.store === "editor")) {
      const n = fixture.normalize.filter((c) => c.key === entry.key).length;
      assert.ok(n >= 5, `${tab}.${entry.key}: ${n} normalize cases`);
    }
  }
  // Every key of the normalised record has cases.
  for (const key of Object.keys(fixture.defaults)) assert.ok(fixture.normalize.some((c) => c.key === key), `no normalize case for ${key}`);
  for (const key of fixture.draftKeys) assert.ok(key in fixture.defaults, `draft key ${key} is not a settings key`);
  assert.deepEqual(fixture.settingsTabsWithApplyFooter, ["editor", "formatter", "appearance", "navigation", "data", "shortcuts", "snippets"]);
  assert.ok(fixture.harvest.length > 100, `harvest has ${fixture.harvest.length} cases`);
});

test("settings-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of settings-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/settings-parity.mjs"', '"generatedBy": "scripts/gpui/settings-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
