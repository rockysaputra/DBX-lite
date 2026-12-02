import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const dataPath = join(root, "crates/dbx-gpui/src/sql/completion/data.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/sql-completion-data.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

test("data.json holds every list the Rust completion port reads", () => {
  const data = JSON.parse(readFileSync(dataPath, "utf8"));
  assert.equal(data.generatedBy, "scripts/gpui/sql-completion-data.mjs");
  assert.ok(data.clickhouse.ordered.length > 1000, "ClickHouse registry");
  assert.ok(data.clickhouse.aggregates.length > 100, "ClickHouse aggregates");
  assert.ok(data.oracleKeywords.includes("CONNECT BY"));
  assert.ok(data.aliasKeywordWords.includes("select"));
  assert.equal(data.sc.SQL_KEYWORDS[0], "SELECT");
  assert.ok(data.dataTypeKeywords.includes("VARCHAR2"), "DATA_TYPE_KEYWORDS spreads ORACLE_SQL_TYPES");
  assert.ok(data.postgresReservedIdentifierKeywords.includes("select"));
  // 订 → d, 单 → d (pinyin-pro).
  const range = data.pinyin.find((r) => r.from <= 0x8ba2 && 0x8ba2 <= r.to);
  assert.equal(range.letters[0x8ba2 - range.from], "d");
});

test("data.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of data.json fails --check", () => {
  const original = readFileSync(dataPath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/sql-completion-data.mjs"', '"generatedBy": "scripts/gpui/sql-completion-data.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
