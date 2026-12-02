import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/editor-themes.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/editor-themes.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

test("editor-themes.json covers every theme, tag and palette", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/editor-themes.mjs");
  // EDITOR_THEMES: "app", 18 concrete themes, "custom".
  assert.equal(fixture.editorThemes.length, 20);
  assert.equal(Object.keys(fixture.themes).length, 18);
  for (const [name, theme] of Object.entries(fixture.themes)) {
    assert.ok(theme.chrome.background, `${name} has a background`);
    assert.ok(theme.tokens.keyword?.color, `${name} colours keywords`);
    assert.deepEqual(Object.keys(theme.tokens), fixture.tags, name);
  }
  assert.ok(fixture.custom.length >= 5);
  // 20 themes x 14 palettes x 2 appearances.
  assert.equal(fixture.resolve.length, 20 * 14 * 2);
  assert.ok(fixture.resolve.every((c) => c.resolved !== "app"));
  assert.ok(fixture.sqlVariableSyntaxDatabaseTypes.length > 20);
});

test("two runs give the same bytes (deterministic)", () => {
  const before = readFileSync(fixturePath, "utf8");
  const first = runCheck();
  assert.equal(first.status, 0, first.stdout + first.stderr);
  assert.equal(readFileSync(fixturePath, "utf8"), before);
});

test("a one-byte edit to editor-themes.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"#282c34"', '"#282c35"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
