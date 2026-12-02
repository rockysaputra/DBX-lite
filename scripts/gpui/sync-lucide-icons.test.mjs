import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join, dirname } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const script = join(dirname(fileURLToPath(import.meta.url)), "sync-lucide-icons.mjs");

test("generated Lucide icons match the manifest (--check)", () => {
  const result = spawnSync(process.execPath, [script, "--check"], { encoding: "utf8" });
  assert.equal(result.status, 0, result.stdout + result.stderr);
});

test("lucide.json covers every @lucide/vue import of the shell, tabs and settings", () => {
  const repo = join(dirname(script), "../..");
  const src = join(repo, "apps/desktop/src");
  const walk = (dir) =>
    readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
      const p = join(dir, e.name);
      return e.isDirectory() ? (e.name === "__tests__" ? [] : walk(p)) : p.endsWith(".vue") ? [p] : [];
    });
  const files = [
    join(src, "App.vue"),
    ...["components/layout", "components/tabs", "components/settings"].flatMap((d) => walk(join(src, d))),
  ];
  const index = readFileSync(join(repo, "node_modules/@lucide/vue/dist/esm/lucide-vue.mjs"), "utf8");
  const manifest = new Set(JSON.parse(readFileSync(join(repo, "crates/dbx-gpui/assets/icons/lucide.json"), "utf8")));
  const missing = [];
  let seen = 0;
  for (const file of files) {
    const text = readFileSync(file, "utf8");
    for (const m of text.matchAll(/import\s*\{([^}]*)\}\s*from\s*["']@lucide\/vue["']/g)) {
      for (const part of m[1].split(",")) {
        const name = part.trim().split(/\s+as\s+/)[0];
        if (!name) continue;
        seen++;
        const hit = index.match(new RegExp(`export \\{[^}]*default as ${name},[^}]*\\} from './icons/([a-z0-9-]+)\\.mjs'`));
        assert.ok(hit, `${name} (${file}) does not resolve in @lucide/vue`);
        if (!manifest.has(hit[1])) missing.push(`${name} -> ${hit[1]} (${file.replace(repo, "")})`);
      }
    }
  }
  assert.ok(seen > 50, "import scan found suspiciously few icons");
  assert.deepEqual(missing, []);
});
