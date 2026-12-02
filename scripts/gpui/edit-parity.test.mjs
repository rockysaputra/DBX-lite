import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/edit-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/edit-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

// The keys the P2.6 tasks replay (plan docs/superpowers/plans/2026-11-07-gpui-p2-6-edit-data.md).
const KEYS = {
  task1: ["capability", "editablePrimaryKeys", "rowIdentifier", "isEditable", "canEditExisting", "syntheticRowId", "hiddenColumn", "readonlyColumn", "metaScope", "queryMeta"],
  task2: ["reuseMode", "findExistingDataTab", "doubleClickAction", "tableSelectSql"],
  task3: ["conditionHistory", "combineWhere", "sortedQuerySql"],
  task4: ["coercion", "rowStatus", "statusFilter", "placement", "clipboardParse", "pastePlan", "cloneClears", "saveOptions", "temporal", "defaultPlaceholder", "booleanValues", "saveActionMode", "saveToolbarState", "deleteToolbarState"],
  task8: ["filterModes", "structuredWhere", "groupedWhere", "filterPersistence", "contextFilterCondition", "columnValueFilter", "cellFilterMenu"],
  task9: ["exportMenu", "exportPlan", "exportFileName"],
};

test("edit-parity.json has every key the plan tasks replay", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/edit-parity.mjs");
  for (const [task, keys] of Object.entries(KEYS)) for (const key of keys) assert.ok(key in fixture, `${task}: missing ${key}`);
  const helperCases = ["editablePrimaryKeys", "rowIdentifier", "isEditable", "canEditExisting", "syntheticRowId", "hiddenColumn", "readonlyColumn"].reduce((n, k) => n + fixture[k].length, 0);
  assert.ok(helperCases >= 80, `editability helpers have ${helperCases} cases`);
  assert.ok(fixture.queryMeta.length >= 25, `queryMeta has ${fixture.queryMeta.length} cases`);
  assert.ok(fixture.coercion.length >= 60, `coercion has ${fixture.coercion.length} cases`);
  assert.equal(fixture.filterModes.options.length, 18);
  assert.equal(fixture.saveOptions.maxBatchInsertRows, 1000);
  assert.equal(fixture.filterPersistence.maxEntries, 128);
  assert.equal(fixture.conditionHistory.maxEntries, 20);
});

test("recorded runs reached the backend call they are about", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  for (const c of fixture.tableSelectSql) if (c.connection.db_type !== "victoriametrics") assert.ok(c.options, `tableSelectSql ${c.name}: no buildTableSelectSql call`);
  for (const c of fixture.exportPlan) assert.equal(c.error, null, `exportPlan ${c.context} ${c.item}: ${c.error}`);
  for (const c of fixture.exportPlan) assert.ok(c.calls.some((call) => call.path), `exportPlan ${c.context} ${c.item}: no file write`);
  for (const s of fixture.saveOptions.scenarios) if (s.state.hasPendingChanges) assert.ok(s.saveOptions, `saveOptions ${s.name}: no prepareDataGridSave call`);
  const reasons = new Set(fixture.queryMeta.map((c) => c.patch.editabilityReason));
  for (const reason of [null, "no-primary-key", "primary-key-not-returned", "aliased-columns", "metadata-unavailable", "cte", "aggregation"]) assert.ok(reasons.has(reason), `queryMeta: no case reads ${reason}`);
});

test("edit-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("an edited edit-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/edit-parity.mjs"', '"generatedBy": "scripts/gpui/edit-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
