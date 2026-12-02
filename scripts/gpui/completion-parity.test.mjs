import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/completion-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/completion-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

// The keys plan docs/superpowers/plans/2026-11-07-gpui-p2-8-editor-settings.md Tasks 6 and 7 replay.
const KEYS = {
  task6: ["schemas", "translations", "dialects", "items", "autoOpen", "triggerPolicy", "normalizeTriggerMode", "triggerOrigins", "historyBoost", "historyOrder", "selectStar", "condition", "conditionHighlight", "conditionQuote", "conditionColumns", "batchColumnSelection", "identifierSearch", "pinyin", "presentation", "presentationSort", "insertion", "chainAfterAccept", "quoteIdentifier", "cteDefinitions", "validFor", "tokens", "statementWindow", "tableNameSpans"],
  task7: ["snippets", "tabStops", "insertHints", "insertHintSupport", "signatureHelp", "hover", "semanticModel", "aliasHighlights", "diagnostics", "intentionActions", "expandWildcard"],
  both: ["specCalls", "specSummary", "sourceHashes"],
};

test("completion-parity.json has every key Tasks 6 and 7 replay", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/completion-parity.mjs");
  for (const [task, keys] of Object.entries(KEYS)) for (const key of keys) assert.ok(key in fixture, `${task}: missing ${key}`);
  // Task 6: ≥ 400 item cases over the 7 dialects, ≥ 60 auto-open / suppression cases.
  assert.ok(fixture.items.length >= 400, `items has ${fixture.items.length} cases`);
  assert.ok(fixture.autoOpen.length >= 60, `autoOpen has ${fixture.autoOpen.length} cases`);
  for (const db of ["postgres", "mysql", "sqlserver", "sqlite", "oracle", "clickhouse", "duckdb"]) assert.ok(fixture.items.some((c) => c.dbType === db && c.items.length > 0), `no items for ${db}`);
  assert.ok(fixture.items.every((c) => !c.error), "a completion case threw");
  assert.ok(fixture.autoOpen.some((c) => c.suppressed) && fixture.autoOpen.some((c) => c.comment) && fixture.autoOpen.some((c) => c.stringLiteral), "suppression cases missing");
  assert.equal(fixture.snippets.defaults.length, 11);
  assert.ok(fixture.tabStops.some((c) => c.steps.length > 2), "no multi-stop snippet");
  assert.ok(Object.keys(fixture.specCalls).length > 20, "spec calls missing");
});

test("completion-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of completion-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/completion-parity.mjs"', '"generatedBy": "scripts/gpui/completion-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
