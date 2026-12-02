import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/redis-value-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/redis-value-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

// The sections the P5.3 Rust tests replay. Later tasks append theirs (re-read this list first).
const SECTIONS = ["base64", "gzipMagic", "compressionInputs", "compression", "parseFloat", "msgpack", "knownDivergences", "autoRefresh", "find", "searchHelpers", "jsonDraft", "zset", "sourceHashes"];
const SPECS = {
  base64: ["base64.spec.ts"],
  compression: ["compression.spec.ts"],
  msgpack: ["msgpack.spec.ts"],
};

test("redis-value-parity.json has every non-empty section the Rust tests replay", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/redis-value-parity.mjs");
  for (const key of SECTIONS) assert.ok(Array.isArray(fixture[key]) ? fixture[key].length > 0 : Object.keys(fixture[key]).length > 0, `empty or missing ${key}`);
  for (const [section, specs] of Object.entries(SPECS)) {
    for (const spec of specs) assert.ok(fixture[section].some((c) => c.spec?.startsWith(spec)), `no case from ${spec}`);
  }
  assert.ok(fixture.base64.length >= 46 && fixture.base64.some((c) => c.throws), "base64: 40 hand cases and a throwing one");
  assert.ok(fixture.compression.some((c) => c.reason === "limit") && fixture.compression.some((c) => c.reason === "corrupt") && fixture.compression.some((c) => c.ok), "compression outcomes");
  for (const c of fixture.compression) assert.ok(fixture.compressionInputs[c.input], `unknown input ${c.input}`);
  assert.ok(fixture.parseFloat.length >= 40);
  assert.ok(fixture.msgpack.length >= 100 && fixture.msgpack.some((c) => c.result === null) && fixture.msgpack.some((c) => c.result));
  assert.ok(fixture.knownDivergences.every((c) => c.input && c.reason));
  const ar = fixture.autoRefresh;
  for (const key of ["normalizeInterval", "countdownValue", "displayTtl", "ttlForExpiryEdit", "tick", "formatBytes"]) assert.ok(ar[key].length > 0, `autoRefresh.${key}`);
  assert.ok(ar.normalizeInterval.length >= 30 && ar.normalizeInterval.some((c) => c.number === "NaN" && c.result === 5), "normalizeInterval: 30 cases and the NaN default");
  assert.ok(ar.formatBytes.some((c) => c.value === 1280 && c.result === "1.3 KB"), "formatBytes rounds ties up");
  for (const key of ["normalizeInterval", "countdownValue", "displayTtl", "ttlForExpiryEdit", "tick"]) assert.ok(ar[key].some((c) => c.spec?.startsWith("redisAutoRefresh.spec.ts")), `no spec case in autoRefresh.${key}`);
});

test("find and jsonDraft sections cover the cases the Rust replays rely on", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.ok(fixture.find.length >= 30 && fixture.find.some((c) => c.matches.length === 1000), "find: 30 cases and the 1000 limit");
  assert.ok(fixture.find.some((c) => c.name.startsWith("dotted capital I") && c.matches.length === 2), "find: the dotted capital I folds only to itself");
  assert.ok(fixture.jsonDraft.length >= 80 && fixture.jsonDraft.some((c) => !c.normalize.ok) && fixture.jsonDraft.some((c) => c.normalize.ok), "jsonDraft: 40 inputs in both modes");
  assert.ok(fixture.jsonDraft.some((c) => c.name === "duplicate members" && c.decoded), "jsonDraft: duplicate members");
});

test("zset section covers the score parsers and the comparator", () => {
  const { zset } = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.ok(zset.scoreValue.length >= 40 && zset.validScore.length >= 40 && zset.sort.length >= 15);
  assert.ok(zset.scoreValue.some((c) => c.input === "-inf" && c.result === "-Infinity") && zset.scoreValue.some((c) => c.input === "0x10" && c.result === "16"));
  assert.ok(zset.validScore.some((c) => c.input === "" && c.result) && zset.validScore.some((c) => c.input === "NaN" && !c.result));
  assert.ok(zset.sort.every((c) => c.asc.length === c.scores.length && c.desc.length === c.scores.length));
});

test("redis-value-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of redis-value-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/redis-value-parity.mjs"', '"generatedBy": "scripts/gpui/redis-value-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
