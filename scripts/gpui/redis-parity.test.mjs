import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/redis-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/redis-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

test("redis-parity.json has the alias sections the Rust tests replay", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/redis-parity.mjs");
  for (const key of ["harvest", "normalize", "alias", "label"]) assert.ok(fixture.alias[key].length > 0, `empty alias.${key}`);
  assert.equal(fixture.alias.normalize.length + fixture.alias.alias.length + fixture.alias.label.length, 30);
  for (const fn of ["normalizeRedisDatabaseAliases", "redisDatabaseAlias", "redisDatabaseLabel"]) {
    assert.ok(fixture.alias.harvest.some((c) => c.fn === fn), `no harvested ${fn} call`);
  }
  assert.ok(fixture.alias.label.some((c) => c.result === "db3 · orders (128)"));
});

test("redis-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of redis-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/redis-parity.mjs"', '"generatedBy": "scripts/gpui/redis-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("redis-parity.json has the key list sections the Rust tests replay", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  const { keyPattern, batch, infiniteScroll, ttl } = fixture;
  for (const key of ["harvest", "escape", "search", "subtree", "budget"]) assert.ok(keyPattern[key].length > 0, `empty keyPattern.${key}`);
  assert.ok(keyPattern.escape.length + keyPattern.search.length + keyPattern.subtree.length + keyPattern.budget.length >= 40);
  assert.ok(keyPattern.budget.some((c) => c.args[0]?.$number === "NaN" && c.result === 50_000));
  assert.deepEqual(batch.chunks.find((c) => c.count === 2500 && c.size === null).lengths, [1000, 1000, 500]);
  assert.equal(batch.chunks.find((c) => c.count === 0).lengths.length, 0);
  assert.ok(batch.unique.length > 0);
  assert.ok(infiniteScroll.harvest.length > 0 && infiniteScroll.cases.length > 0);
  assert.equal(ttl.format.length, 30);
  for (const fn of ["computeTtlCountdownValue", "computeDisplayTtl"]) assert.ok(ttl.harvest.some((c) => c.fn === fn), `no harvested ${fn} call`);
  assert.ok(ttl.badge.some((c) => c.tone === "noExpiry") && ttl.badge.some((c) => c.tone === "soon") && ttl.badge.some((c) => c.tone === "normal"));
  assert.ok(ttl.format.some((c) => c.args[0] === 3661 && c.result === "redis.ttlHour:1 redis.ttlMinute:1"));
});

test("redis-parity.json has the key tree corpus the Rust tests replay", () => {
  const { tree } = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(tree.length, 60);
  assert.ok(tree.some((c) => c.keys.length === 5000) && tree.some((c) => c.keys.length === 1));
  const nul = tree.find((c) => c.name === "nul");
  assert.ok(nul.groups.some((id) => id.includes("\\u0000")));
  const empty = tree.find((c) => c.name === "empty-segment");
  assert.ok(empty.expanded.some((r) => r.kind === "group" && r.label === ""));
  for (const c of tree) {
    assert.equal(c.snapshots.length, 6, c.name);
    assert.ok(c.collapsed.every((r) => r.depth === 0), c.name);
  }
});

test("redis-parity.json has the search history and key template cases the Rust tests replay", () => {
  const { history, templates } = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(history.max, 20);
  assert.ok(history.scenarios.length >= 36);
  const names = history.scenarios.map((s) => s.name);
  for (const prefix of ["spec: remembers", "spec: keeps earlier", "spec: forgets one", "spec: scoped", "spec: empty", "cap:", "dup:", "forget:", "query:", "scope:", "corrupt:"]) {
    assert.ok(names.some((n) => n.startsWith(prefix)), `no ${prefix} scenario`);
  }
  const cap = history.scenarios.find((s) => s.name.startsWith("cap: 21"));
  assert.equal(cap.ops.find((o) => o.op === "load").result.length, 20);
  assert.ok(history.scenarios.some((s) => s.ops.some((o) => o.connection.includes("\u0001"))));
  assert.ok(history.scenarios.some((s) => s.initial !== null && s.final === null));
  assert.equal(history.scopeKey[0].result, "connection\u00010");
  assert.ok(templates.harvest.some((c) => c.fn === "resolveRedisKeyTemplates") && templates.harvest.some((c) => c.fn === "filterRedisKeyTemplates"));
  assert.ok(templates.normalize.length + templates.resolve.length + templates.filter.length >= 40);
  assert.ok(templates.normalize.some((c) => typeof c.args[0] === "string" && c.args[0].includes("\r\n")));
  assert.ok(templates.normalize.some((c) => Array.isArray(c.args[0]) && c.args[0].some((v) => typeof v !== "string")));
});

test("redis-parity.json has the expiry cases the Rust tests replay", () => {
  const { expiry } = JSON.parse(readFileSync(fixturePath, "utf8"));
  const parsed = Object.fromEntries(expiry.parse.map((c) => [c.args[0], c.result]));
  assert.equal(parsed[" 60 "], 60);
  assert.equal(parsed["0"], null);
  assert.equal(parsed["01"], null);
  assert.equal(parsed["9007199254740992"], null);
  assert.equal(parsed["1e3"], null);
  const at = expiry.validate.filter((c) => c.mode === "at" && c.date);
  assert.ok(at.some((c) => c.nowOffsetMs === 0 && c.result.reason === "past"), "equal to now is past");
  assert.ok(at.some((c) => c.nowOffsetMs === -1 && c.result.valid && c.result.atIsDate));
  assert.deepEqual(expiry.validate.find((c) => c.mode === "at" && !c.date).result, { valid: false, reason: "date" });
  const names = Object.fromEntries(expiry.batch.map((b) => [b.name, b]));
  assert.deepEqual(names["2500"].calls.map((c) => c.length), [1000, 1000, 500]);
  assert.deepEqual(names["duplicates"].calls.map((c) => c.length), [3]);
  assert.deepEqual(names["throwing middle chunk"].summary.errors, ["boom 2"]);
  assert.equal(names["throwing middle chunk"].summary.failed.length, 1000);
  assert.equal(names["every chunk throws"].summary.applied, 0);
});
