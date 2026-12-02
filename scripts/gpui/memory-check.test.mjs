import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { evaluate, median } from "./memory-check.mjs";

const fixture = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "fixtures/memory-sample.jsonl"), "utf8");
const MIB = 1024 * 1024;

test("median picks the middle value", () => {
  assert.equal(median([3, 1, 2]), 2);
});

test("fixture medians sit on the baselines and pass", () => {
  const r = evaluate(fixture.split("\n"));
  assert.equal(r.idle, 182.7);
  assert.equal(r.fiveTabs, 389.5);
  assert.equal(r.pass, true);
});

test("a five-tabs median of 430 MiB fails", () => {
  const lines = fixture
    .split("\n")
    .filter(Boolean)
    .map((l) => JSON.parse(l));
  for (const l of lines) {
    if (l.mark === "five-tabs" && l.run <= 2) l.physFootprintBytes = Math.round(430 * MIB);
  }
  const r = evaluate(lines.map((l) => JSON.stringify(l)));
  assert.equal(r.fiveTabs, 430);
  assert.equal(r.pass, false);
});

import { spawnSync } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";

const script = join(dirname(fileURLToPath(import.meta.url)), "memory-check.mjs");
const parsed = () => fixture.split("\n").filter(Boolean).map((l) => JSON.parse(l));

function cli(lines, extra = []) {
  const file = join(mkdtempSync(join(tmpdir(), "memchk-")), "in.jsonl");
  writeFileSync(file, lines.map((l) => JSON.stringify(l)).join("\n") + "\n");
  const r = spawnSync(process.execPath, [script, "--input", file, ...extra], { encoding: "utf8" });
  return { code: r.status, out: r.stdout + r.stderr };
}

test("one run missing its five-tabs line exits 2 with a clear message", () => {
  const lines = parsed().filter((l) => !(l.run === 3 && l.mark === "five-tabs"));
  const r = cli(lines, ["--runs", "3"]);
  assert.equal(r.code, 2);
  assert.match(r.out, /five-tabs.*2 sample\(s\), expected 3/);
});

test("a mark missing entirely exits 2", () => {
  const r = cli(parsed().filter((l) => l.mark !== "five-tabs"));
  assert.equal(r.code, 2);
  assert.match(r.out, /five-tabs.*0 sample/);
});

test("a non-finite footprint exits 2", () => {
  const lines = parsed();
  lines[1].physFootprintBytes = null;
  const r = cli(lines);
  assert.equal(r.code, 2);
  assert.match(r.out, /physFootprintBytes/);
});

test("the gate compares the raw median, not the rounded one", () => {
  const lines = parsed();
  for (const l of lines) if (l.mark === "idle") l.physFootprintBytes = Math.round(200.96 * MIB);
  const r = evaluate(lines.map((l) => JSON.stringify(l)));
  assert.equal(r.pass, true);
});
