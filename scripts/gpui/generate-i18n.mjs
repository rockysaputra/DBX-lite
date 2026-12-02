// Flattens the Vue i18n locale tables into crates/dbx-gpui/locales/<code>.json.
// Usage: node --import tsx scripts/gpui/generate-i18n.mjs [--check]
import { readFileSync, writeFileSync, mkdirSync, existsSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const i18nDir = join(root, "apps/desktop/src/i18n");
const outDir = join(root, "crates/dbx-gpui/locales");
const check = process.argv.includes("--check");

const indexSrc = readFileSync(join(i18nDir, "index.ts"), "utf8");
const m = indexSrc.match(/supportedLocales:\s*Locale\[\]\s*=\s*\[([^\]]*)\]/);
if (!m) {
  console.error("could not find supportedLocales in index.ts");
  process.exit(2);
}
const codes = [...m[1].matchAll(/"([^"]+)"/g)].map((x) => x[1]);

function flatten(value, prefix, out) {
  if (typeof value === "string") {
    out[prefix] = value;
  } else if (typeof value === "number" || typeof value === "boolean") {
    out[prefix] = String(value);
  } else if (Array.isArray(value)) {
    value.forEach((v, i) => flatten(v, `${prefix}.${i}`, out));
  } else if (value && typeof value === "object") {
    for (const [k, v] of Object.entries(value)) flatten(v, prefix ? `${prefix}.${k}` : k, out);
  }
  return out;
}

const sorted = (o) => Object.fromEntries(Object.keys(o).sort().map((k) => [k, o[k]]));

const tables = {};
for (const code of codes) {
  const mod = await import(pathToFileURL(join(i18nDir, "locales", `${code}.ts`)).href);
  tables[code] = flatten(mod.default, "", {});
}
// Vue falls back to English for missing keys (fallbackLocale: "en"); bake that
// in so the runtime only has to parse the active locale's table.
const en = tables.en;
// Keys the GPUI app adds with no Vue counterpart (the `gpui.` namespace, English text in every locale).
// A Vue key of the same name wins, so an overlay entry can retire when Vue gains one.
const overlay = JSON.parse(readFileSync(join(dirname(fileURLToPath(import.meta.url)), "i18n-gpui-only.json"), "utf8"));
let drift = false;
for (const code of codes) {
  const merged = sorted({ ...overlay, ...en, ...tables[code] });
  const text = JSON.stringify(merged, null, 2) + "\n";
  const file = join(outDir, `${code}.json`);
  if (check) {
    if (!existsSync(file) || readFileSync(file, "utf8") !== text) {
      console.error(`drift: ${file}`);
      drift = true;
    }
  } else {
    mkdirSync(outDir, { recursive: true });
    writeFileSync(file, text);
  }
}
process.exit(drift ? 1 : 0);
