import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/editor-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/editor-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

test("editor-parity.json has the P2.8 Task 9 keys", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/editor-parity.mjs");
  assert.ok(fixture.cases.length > 0, "the foundation edit cases are still there");
  // Plan Task 9: ≥ 40 cases per editing key and ≥ 250 vim key-sequence cases.
  const counts = {
    comments: fixture.comments.length,
    lines: fixture.lines.length,
    case: fixture.case.length,
    delimitedList: fixture.delimitedList.cases.length,
    inListPaste: fixture.inListPaste.build.length + fixture.inListPaste.flow.length,
    searchQuery: fixture.searchQuery.cases.length + fixture.searchQuery.appendSelection.length,
    occurrences: fixture.occurrences.length,
    extendSelection: fixture.extendSelection.length,
  };
  for (const [key, n] of Object.entries(counts)) assert.ok(n >= 40, `${key} has ${n} cases`);
  assert.ok(fixture.crlf.length >= 5, "crlf cases missing");
  assert.ok(fixture.vim.cases.length >= 250, `vim has ${fixture.vim.cases.length} cases`);
  assert.equal(fixture.vim.library, "@replit/codemirror-vim@6.3.0");
  assert.ok(fixture.vim.cases.every((c) => !c.expected.error), "a vim case threw");
  for (const mode of ["insert", "replace", "visual", "visual-line", "visual-block", "normal"]) assert.ok(fixture.vim.cases.some((c) => c.expected.mode === mode), `no vim case ends in ${mode}`);
  assert.ok(fixture.vim.cases.some((c) => c.source === "hand"), "hand-written layout cases missing");
  assert.ok(fixture.vim.cases.some((c) => c.expected.saveEvents === 1), ":w save case missing");
});

test("editor-parity.json matches the CodeMirror editor (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of editor-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/editor-parity.mjs"', '"generatedBy": "scripts/gpui/editor-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
