#!/usr/bin/env node
// Memory guard for the GPUI build: runs the five-wide-tabs scenario N times in
// release mode and fails when the median phys_footprint exceeds baseline +10%.
import { spawnSync } from "node:child_process";
import { mkdirSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const MIB = 1024 * 1024;
export const BASELINE = { idleMb: 182.7, fiveTabsMb: 389.5, tolerance: 0.1 };

export function median(numbers) {
  if (numbers.length === 0) return NaN;
  const sorted = [...numbers].sort((a, b) => a - b);
  const mid = sorted.length >> 1;
  return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
}

const round1 = (n) => Math.round(n * 10) / 10;
const FIELDS = [
  ["footprint", "physFootprintBytes"],
  ["graphics", "graphicsFootprintBytes"],
  ["internal", "internalBytes"],
  ["heap", "heapInUseBytes"],
];

export function evaluate(lines, baseline = BASELINE) {
  const { idleMb, fiveTabsMb, tolerance, runs } = { ...BASELINE, ...baseline };
  const samples = lines
    .map((l) => l.trim())
    .filter(Boolean)
    .map((l) => JSON.parse(l));
  const medians = (mark) => {
    const marked = samples.filter((s) => s.mark === mark);
    if (marked.length === 0 || (runs != null && marked.length !== runs)) {
      throw new Error(`mark "${mark}" has ${marked.length} sample(s), expected ${runs ?? "at least 1"}`);
    }
    for (const s of marked) {
      if (!Number.isFinite(s.physFootprintBytes)) {
        throw new Error(`mark "${mark}" run ${s.run}: physFootprintBytes is not a finite number`);
      }
    }
    return Object.fromEntries(
      FIELDS.map(([name, key]) => {
        const values = marked.map((s) => s[key]).filter((v) => Number.isFinite(v));
        return [name, median(values) / MIB];
      }),
    );
  };
  const limit = (mb) => Math.round(mb * (1 + tolerance) * 100) / 100;
  const idleRow = { mark: "idle", limit: limit(idleMb), ...medians("idle") };
  const fiveRow = { mark: "five-tabs", limit: limit(fiveTabsMb), ...medians("five-tabs") };
  const pass = idleRow.footprint <= idleRow.limit && fiveRow.footprint <= fiveRow.limit;
  return { idle: round1(idleRow.footprint), fiveTabs: round1(fiveRow.footprint), pass, rows: [idleRow, fiveRow] };
}

function formatTable(result) {
  const head = ["mark", "footprint", "graphics", "internal", "heap", "limit"];
  const body = result.rows.map((r) => head.map((h) => (h === "mark" ? r.mark : Number.isFinite(r[h]) ? r[h].toFixed(h === "limit" ? 2 : 1) : "n/a")));
  const widths = head.map((h, i) => Math.max(h.length, ...body.map((r) => r[i].length)));
  const fmt = (cells) => cells.map((c, i) => c.padStart(widths[i])).join("  ");
  return [`MiB (median)`, fmt(head), ...body.map(fmt)].join("\n");
}

function parseArgs(argv) {
  const args = { runs: 3, runsGiven: false, input: null };
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--runs") (args.runs = Number(argv[++i])), (args.runsGiven = true);
    else if (argv[i] === "--input") args.input = argv[++i];
    else throw new Error(`unknown argument ${argv[i]}`);
  }
  if (!Number.isInteger(args.runs) || args.runs < 1) throw new Error("--runs must be a positive integer");
  return args;
}

function cargo(args, env = {}) {
  const r = spawnSync("cargo", args, { stdio: "inherit", env: { ...process.env, ...env } });
  if (r.status !== 0) throw new Error(`cargo ${args.join(" ")} exited with ${r.status}`);
}

function main() {
  const args = parseArgs(process.argv.slice(2));
  let input = args.input;
  if (!input) {
    const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
    const dir = join(root, "target/gpui-memory");
    mkdirSync(dir, { recursive: true });
    input = join(dir, `${new Date().toISOString().replace(/:/g, "-")}.jsonl`);
    cargo(["build", "--release", "-p", "dbx-gpui"]);
    for (let run = 1; run <= args.runs; run++) {
      cargo(["run", "--release", "-p", "dbx-gpui"], {
        DBX_GPUI_SCENARIO: "five-wide-tabs",
        DBX_GPUI_RUN: String(run),
        DBX_GPUI_MEASURE_OUT: input,
      });
    }
  }
  const result = evaluate(readFileSync(input, "utf8").split("\n"), {
    runs: args.input && !args.runsGiven ? undefined : args.runs,
  });
  console.log(formatTable(result));
  console.log(result.pass ? "PASS" : "FAIL: median footprint above baseline + 10%");
  process.exit(result.pass ? 0 : 1);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    main();
  } catch (error) {
    console.error(error.message);
    process.exit(2);
  }
}
