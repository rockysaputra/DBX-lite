#!/usr/bin/env node
// Bundles the Vue SQL formatter modules into one script for the GPUI formatter engine
// (crates/dbx-gpui/src/sql_format, Ruling Q1 of the P2.8 plan). GPUI evaluates the
// bundle in QuickJS (rquickjs), so the formatting rules stay the Vue ones by construction.
//
// Bundled: lib/sql/sqlFormatter.ts (SF), lib/sql/sqlFormatterConfig.ts (SFC),
// lib/sql/autoFormat.ts with its JSON/XML helpers, and the npm `sql-formatter` that SF
// loads through `await import("sql-formatter")` (inlined by esbuild). The exports land
// on one global object, `DbxSqlFormat`.
//
// The header records the generator, the `sql-formatter` version, a SHA-256 per bundled
// DBX source file and the SHA-256 of the bundle body (checked by the Rust tests).
//
//   node scripts/gpui/sql-format-bundle.mjs [--check]
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { readCurrent } from "./check-source.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
export const OUTPUT = join(root, "crates/dbx-gpui/assets/sql-format/bundle.js");
export const GLOBAL_NAME = "DbxSqlFormat";

// esbuild 0.28.0 is installed as tsx's dependency (pnpm does not hoist it to the root).
const requireFromRoot = createRequire(join(root, "package.json"));
const esbuild = createRequire(requireFromRoot.resolve("tsx/package.json"))("esbuild");

/** The engine API: the Vue exports the GPUI engine calls (P2.8 Task 5 "Mirrors"). */
const ENTRY = `export { formatSqlText, formatSqlForEditing, formatSqlForDisplay, compressSqlText, sqlFormatDialectForDbType, canFormatSqlForDatabaseType, MAX_SQL_FORMAT_CHARS } from "@/lib/sql/sqlFormatter";
export { detectAndFormatStructured } from "@/lib/sql/autoFormat";
export { DEFAULT_SQL_FORMATTER_SETTINGS, normalizeSqlFormatterSettings, parseSqlFormatterConfig, serializeSqlFormatterConfig } from "@/lib/sql/sqlFormatterConfig";
`;

const sha256 = (text) => createHash("sha256").update(text).digest("hex");

export async function buildBundle() {
  const result = await esbuild.build({
    stdin: { contents: ENTRY, resolveDir: join(root, "apps/desktop/src"), sourcefile: "sql-format-entry.js", loader: "js" },
    absWorkingDir: root,
    tsconfig: join(root, "apps/desktop/tsconfig.json"),
    bundle: true,
    write: false,
    metafile: true,
    format: "iife",
    globalName: GLOBAL_NAME,
    platform: "browser",
    target: "es2022",
    splitting: false,
    sourcemap: false,
    minify: false,
    legalComments: "eof",
    logLevel: "silent",
  });
  const body = result.outputFiles[0].text;
  const sources = Object.keys(result.metafile.inputs)
    .filter((path) => path.startsWith("apps/desktop/src/") && path.endsWith(".ts"))
    .sort();
  const formatterVersion = JSON.parse(readFileSync(requireFromRoot.resolve("sql-formatter/package.json"), "utf8")).version;
  const header = [
    "// generatedBy: scripts/gpui/sql-format-bundle.mjs (do not edit; regenerate with `node scripts/gpui/sql-format-bundle.mjs`)",
    `// sql-formatter: ${formatterVersion}`,
    ...sources.map((path) => `// source: ${path} sha256=${sha256(readFileSync(join(root, path), "utf8"))}`),
    `// bundleSha256: ${sha256(body)}`,
    "",
  ].join("\n");
  return { text: header + body, sources, formatterVersion };
}

const isMain = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const { text } = await buildBundle();
  if (process.argv.includes("--check")) {
    const current = readCurrent(OUTPUT);
    if (current !== text) {
      console.error("sql-format bundle.js is stale or missing.");
      console.error("Regenerate: node scripts/gpui/sql-format-bundle.mjs");
      process.exit(1);
    }
    console.log("sql-format bundle.js is up to date");
  } else {
    mkdirSync(dirname(OUTPUT), { recursive: true });
    writeFileSync(OUTPUT, text);
    console.log(`wrote ${OUTPUT} (${Buffer.byteLength(text)} bytes)`);
  }
}
