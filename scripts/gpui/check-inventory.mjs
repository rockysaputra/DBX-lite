#!/usr/bin/env node
// Verifies docs/gpui/inventory covers every reachable Vue component and every persisted localStorage key.
import { readdirSync, readFileSync, existsSync } from "node:fs";
import { join, relative, dirname, sep } from "node:path";
import { fileURLToPath } from "node:url";

// Component dirs not reachable in Lite (verified against liteConnectionOptions.ts; see README).
export const EXCLUDED_COMPONENT_DIRS = ["mq", "mqtt", "nacos", "consul", "zookeeper", "etcd", "hbase", "meilisearch"];

const SKIP_DIRS = new Set(["__tests__", "node_modules", "fixtures"]);

function walk(dir, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    if (e.isDirectory()) {
      if (!SKIP_DIRS.has(e.name)) walk(join(dir, e.name), out);
    } else out.push(join(dir, e.name));
  }
  return out;
}

const posix = (p) => p.split(sep).join("/");

export function listComponents(src) {
  const excluded = EXCLUDED_COMPONENT_DIRS.map((d) => `components/${d}/`);
  return walk(src)
    .filter((f) => f.endsWith(".vue"))
    .map((f) => posix(relative(src, f)))
    .filter((rel) => !excluded.some((x) => rel.startsWith(x)))
    .sort();
}

const STR = String.raw`(?:"([^"\n]*)"|'([^'\n]*)'|` + "`([^`\\n]*)`)";
const CALL_RE = new RegExp(String.raw`(?:(?:local|session)Storage\s*\.\s*(?:getItem|setItem|removeItem)|safeLocalStorage(?:Get|Set|Remove))\s*\(\s*` + STR, "g");
const CONST_RE = new RegExp(String.raw`\b[A-Za-z0-9_]*STORAGE_KEY[A-Za-z0-9_]*\s*(?::\s*[A-Za-z]+\s*)?=\s*` + STR, "g");

// Other key constants (e.g. HISTORY_KEY, *_SESSION_KEY, *_PREFIX) are only counted when the value is a dbx- or dbx: name.
const DBX_CONST_RE = new RegExp(String.raw`\b[A-Za-z0-9_]*(?:KEY|Key|PREFIX|Prefix)[A-Za-z0-9_]*\s*(?::\s*[A-Za-z]+\s*)?=\s*` + STR, "g");

export function listPersistedKeys(src) {
  const keys = new Set();
  const files = walk(src).filter((f) => /\.(ts|vue|js|mjs)$/.test(f) && !/\.(spec|test)\.[tj]s$/.test(f));
  for (const f of files) {
    const text = readFileSync(f, "utf8");
    for (const re of [CALL_RE, CONST_RE, DBX_CONST_RE]) {
      for (const m of text.matchAll(re)) {
        let key = m[1] ?? m[2] ?? m[3];
        const i = key.indexOf("${");
        if (i >= 0) key = key.slice(0, i);
        if (!key) continue;
        if (re === DBX_CONST_RE && !/^dbx[-:]/.test(key)) continue;
        keys.add(key);
      }
    }
  }
  return [...keys].sort();
}

export function check(src, inventory) {
  const mds = existsSync(inventory) ? readdirSync(inventory).filter((f) => f.endsWith(".md")) : [];
  const documented = new Set();
  let keysDoc = "";
  for (const f of mds) {
    if (f === "README.md") continue;
    const text = readFileSync(join(inventory, f), "utf8");
    for (const m of text.matchAll(/^###\s+(\S+\.vue)\s*$/gm)) documented.add(m[1]);
    if (f === "persisted-keys.md") keysDoc = text;
  }
  const missingComponents = listComponents(src).filter((c) => !documented.has(c));
  const missingKeys = listPersistedKeys(src).filter((k) => !keysDoc.includes("`" + k + "`"));
  return { missingComponents, missingKeys };
}

function arg(name, def) {
  const i = process.argv.indexOf(name);
  return i >= 0 ? process.argv[i + 1] : def;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
  const src = arg("--src", join(root, "apps/desktop/src"));
  const inventory = arg("--inventory", join(root, "docs/gpui/inventory"));
  const { missingComponents, missingKeys } = check(src, inventory);
  if (missingComponents.length) {
    console.log(`Missing components (${missingComponents.length}):`);
    const byArea = new Map();
    for (const c of missingComponents) {
      const area = c.startsWith("components/") ? c.split("/").slice(0, 2).join("/") : c.split("/")[0];
      byArea.set(area, (byArea.get(area) ?? 0) + 1);
      console.log(`  ${c}`);
    }
    console.log("Missing per area:");
    for (const [a, n] of byArea) console.log(`  ${a}: ${n}`);
  }
  if (missingKeys.length) {
    console.log(`Missing persisted keys (${missingKeys.length}):`);
    for (const k of missingKeys) console.log(`  ${k}`);
  }
  if (missingComponents.length || missingKeys.length) process.exit(1);
  console.log("Inventory complete.");
}
