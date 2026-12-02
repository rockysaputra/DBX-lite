import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/grid-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/grid-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

test("grid-parity.json has every key", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/grid-parity.mjs");
  for (const key of ["typeKind", "isNumeric", "textRole", "typeColors", "paint", "cellText"]) assert.ok(key in fixture, `missing ${key}`);
  assert.ok(fixture.typeKind.length >= 120, `typeKind has ${fixture.typeKind.length} cases`);
  assert.ok(fixture.cellText.length >= 40, `cellText has ${fixture.cellText.length} cases`);
  assert.equal(fixture.textRole.length, 128);
  for (const scheme of ["light", "dark", "darkTooltip"]) assert.equal(Object.keys(fixture.typeColors[scheme]).length, 9, scheme);
  for (const mode of ["light", "dark"]) assert.equal(Object.keys(fixture.paint[mode]).length, 18, mode);
  for (const key of ["widths", "rowNumberWidth", "maxRowNumber", "layoutScopeKey", "layoutParse", "allNull", "columnOrder"]) assert.ok(key in fixture, `missing ${key}`);
  assert.ok(fixture.widths.cases.length >= 40, `widths has ${fixture.widths.cases.length} cases`);
  assert.deepEqual(Object.keys(fixture.widths.presets).sort(), ["comfortable", "compact", "standard"]);
  assert.ok(fixture.rowNumberWidth.length >= 10);
  assert.ok(fixture.columnOrder.length >= 15, `columnOrder has ${fixture.columnOrder.length} cases`);
  assert.ok(fixture.layoutParse.layouts.length >= 10);
  for (const key of ["selection", "navigation", "summary", "copyPreference", "copy"]) assert.ok(key in fixture, `missing ${key}`);
  assert.ok(fixture.selection.length >= 10, `selection has ${fixture.selection.length} scripts`);
  assert.ok(fixture.navigation.cells.length >= 100);
  assert.ok(fixture.summary.cases.length >= 8);
  assert.equal(fixture.copyPreference.length, 18 * 4);
});

test("copy records the Vue extractor requests", () => {
  const { copy } = JSON.parse(readFileSync(fixturePath, "utf8"));
  const sent = copy.cases.flatMap((c) => c.extractors.filter((e) => e.request));
  assert.ok(sent.length >= 60, `${sent.length} requests`);
  const unsupported = copy.cases.find((c) => c.name === "inconsistent cells");
  assert.equal(unsupported.smart.request, null);
  assert.equal(unsupported.smart.toasts[0][1], 5000);
  // Ruling R1: a JSON copy of an integer beyond 2^53 carries the exact digits as a string.
  const range = copy.cases.find((c) => c.name === "2x3 range");
  const json = range.extractors.find((e) => e.extractor === "json").request;
  assert.equal(json.rows[0][1], "9007199254740993");
});

test("color-mix fills are the @supports results, not the rgb fallbacks", () => {
  const { paint } = JSON.parse(readFileSync(fixturePath, "utf8"));
  // DataGrid.vue:13669-13701 with the tokens.css light/dark tokens (see the Task 2 report).
  assert.equal(paint.light.cell_selected, "rgb(231, 241, 255)");
  assert.equal(paint.light.cell_hover, "rgba(245, 245, 245, 0.5)");
  assert.equal(paint.light.crosshair_row, "rgb(176, 176, 176)");
  assert.equal(paint.dark.crosshair_col, "rgb(114, 114, 118)");
  assert.equal(paint.dark.cell_selected, "rgb(20, 40, 60)");
});

test("grid-parity.json matches the Vue grid (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("an edited grid-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"kind": "integer"', '"kind": "string"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("header fixtures (Task 5) cover the menus, the local sort and the header type", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  for (const key of ["sortMenu", "compactMenu", "headerMenu", "headerType"]) {
    assert.ok(Array.isArray(fixture[key]) && fixture[key].length > 0, key);
  }
  assert.ok(fixture.localSort.cases.length >= 10);
  assert.ok(fixture.localSort.cases.every((c) => c.indexes.length === JSON.parse(c.json).length));
  assert.ok(fixture.headerMenu.length >= 200);
});
