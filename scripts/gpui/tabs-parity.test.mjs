import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/tabs-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/tabs-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

// The keys the P2.7 tasks replay (plan docs/superpowers/plans/2026-11-07-gpui-p2-7-tabs-history-library.md).
const KEYS = {
  task1: ["tabs", "connections", "displayTitle", "presentation", "colorStyle", "dirtyTitleStyle", "closeActions"],
  task3: ["tabMenu", "tabNavigationHistory", "tabSwitcher", "tabSwitcherKeyboard"],
  task4: ["titleCollator"],
  task6: ["serializeOpenTabs", "restoreOpenTabsPayload", "tabUiState"],
  task7: ["queryResultSize", "selectInactiveResultEvictions", "selectResultCachePruneKeys", "tabResultCacheKey", "tabResultSnapshotBytes"],
  task8: ["historyActivityKind", "historyRestoreTarget", "historyTimeRange", "historySearch", "canRollbackHistoryEntry", "transitionRightSidebarPanels", "enforceRightSidebarPanelExclusivity"],
  task9: ["savedSqlFileName", "savedSqlHistory", "savedSqlDatabaseTree", "savedSqlClipboard", "savedSqlFolderCounts", "savedSqlExecutionTarget"],
  task10: ["sqlFileFolders"],
};

test("tabs-parity.json has every key the plan tasks replay", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/tabs-parity.mjs");
  for (const [task, keys] of Object.entries(KEYS)) for (const key of keys) assert.ok(key in fixture, `${task}: missing ${key}`);
  // Task 1: ≥ 60 title cases, ≥ 20 tooltip cases, classic/separated × active/inactive × colour/none.
  assert.ok(fixture.displayTitle.length >= 60, `displayTitle has ${fixture.displayTitle.length} cases`);
  assert.ok(fixture.presentation.length >= 20, `presentation has ${fixture.presentation.length} cases`);
  for (const classic of [true, false]) for (const active of [true, false]) for (const colored of [true, false]) assert.ok(fixture.colorStyle.some((c) => c.classic === classic && c.active === active && !!c.color === colored), `colorStyle classic=${classic} active=${active} color=${colored}`);
  const modes = new Set(fixture.tabs.map((t) => t.mode));
  for (const mode of ["query", "data", "structure", "mongo", "redis", "objects"]) assert.ok(modes.has(mode), `no ${mode} tab`);
  assert.equal(fixture.tabUiState.maxBytes, 64 * 1024);
});

test("tabs-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of tabs-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/tabs-parity.mjs"', '"generatedBy": "scripts/gpui/tabs-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
