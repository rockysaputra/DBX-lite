#!/usr/bin/env node
// Runs every Node-side check for the GPUI build in one go: the script tests and the
// drift checks that keep generated files in step with the Vue sources.
//
//   node scripts/gpui/check-all.mjs      (or: pnpm gpui:check)
//
// Drift checks: i18n tables (generate-i18n), settings defaults (export-settings-defaults),
// Lucide icons (sync-lucide-icons), connection profiles + database logos (connection-profiles), the editor parity fixture (editor-parity), the connection parity fixture (connection-parity), the grid parity fixture (grid-parity), the SQL formatter bundle (sql-format-bundle), the format parity fixture (format-parity), the editor themes fixture (editor-themes), the edit and tabs parity fixtures (edit-parity, tabs-parity), the sidebar parity fixture + Rust tables (sidebar-parity), the query parity fixture (query-parity), the completion and connection transfer fixtures (completion-parity, connection-transfer-parity), the settings, shortcut and SQL parameter fixtures (settings-parity, shortcut-parity, sql-params-parity), the structure parity and structure UI parity fixtures (structure-parity, structure-ui-parity), the explain parity fixture (explain-parity), the diagram parity fixture (diagram-parity), the table import and transfer parity fixtures (table-import-parity, transfer-parity), the shared widgets parity fixture (widgets-parity), the Redis value parity fixture (redis-value-parity), the Redis console parity fixture and Rust tables (redis-console-parity) and the
// feature inventory (check-inventory). Exits 1 when any step fails. The Rust side
// (cargo fmt / clippy / test) and the memory guard (memory-check.mjs) run separately.
import { spawnSync } from "node:child_process";
import { readdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const dir = "scripts/gpui";
const tests = readdirSync(join(root, dir))
  .filter((f) => f.endsWith(".test.mjs"))
  .sort()
  .map((f) => `${dir}/${f}`);
// The generators import the Vue sources (TypeScript), so they run under tsx with the app's tsconfig.
const tsx = ["--import", "tsx"];

const steps = [
  { name: "script tests", args: ["--test", ...tests] },
  { name: "i18n drift", args: [...tsx, `${dir}/generate-i18n.mjs`, "--check"] },
  { name: "settings defaults drift", args: [...tsx, `${dir}/export-settings-defaults.mjs`, "--check"] },
  { name: "lucide icons drift", args: [`${dir}/sync-lucide-icons.mjs`, "--check"] },
  { name: "connection profiles drift", args: [...tsx, `${dir}/connection-profiles.mjs`, "--check"] },
  { name: "editor parity drift", args: [...tsx, `${dir}/editor-parity.mjs`, "--check"] },
  { name: "connection parity drift", args: [...tsx, `${dir}/connection-parity.mjs`, "--check"] },
  { name: "connection form fields drift", args: [...tsx, `${dir}/connection-form-fields.mjs`, "--check"] },
  { name: "grid parity drift", args: [...tsx, `${dir}/grid-parity.mjs`, "--check"] },
  { name: "sql format bundle drift", args: [`${dir}/sql-format-bundle.mjs`, "--check"] },
  { name: "format parity drift", args: [...tsx, `${dir}/format-parity.mjs`, "--check"] },
  { name: "editor themes drift", args: [...tsx, `${dir}/editor-themes.mjs`, "--check"] },
  { name: "edit parity drift", args: [...tsx, `${dir}/edit-parity.mjs`, "--check"] },
  { name: "tabs parity drift", args: [...tsx, `${dir}/tabs-parity.mjs`, "--check"] },
  { name: "sidebar parity drift", args: [...tsx, `${dir}/sidebar-parity.mjs`, "--check"] },
  { name: "query parity drift", args: [...tsx, `${dir}/query-parity.mjs`, "--check"] },
  { name: "completion parity drift", args: [...tsx, `${dir}/completion-parity.mjs`, "--check"] },
  { name: "sql completion data drift", args: [...tsx, `${dir}/sql-completion-data.mjs`, "--check"] },
  { name: "connection transfer parity drift", args: [...tsx, `${dir}/connection-transfer-parity.mjs`, "--check"] },
  { name: "settings parity drift", args: [...tsx, `${dir}/settings-parity.mjs`, "--check"] },
  { name: "shortcut parity drift", args: [...tsx, `${dir}/shortcut-parity.mjs`, "--check"] },
  { name: "sql params parity drift", args: [...tsx, `${dir}/sql-params-parity.mjs`, "--check"] },
  { name: "structure parity drift", args: [...tsx, `${dir}/structure-parity.mjs`, "--check"] },
  { name: "structure UI parity drift", args: [...tsx, `${dir}/structure-ui-parity.mjs`, "--check"] },
  { name: "explain parity drift", args: [...tsx, `${dir}/explain-parity.mjs`, "--check"] },
  { name: "diagram parity drift", args: [...tsx, `${dir}/diagram-parity.mjs`, "--check"] },
  { name: "table import parity drift", args: [...tsx, `${dir}/table-import-parity.mjs`, "--check"] },
  { name: "transfer parity drift", args: [...tsx, `${dir}/transfer-parity.mjs`, "--check"] },
  { name: "lineage parity drift", args: [...tsx, `${dir}/lineage-parity.mjs`, "--check"] },
  { name: "widgets parity drift", args: [...tsx, `${dir}/widgets-parity.mjs`, "--check"] },
  { name: "redis parity drift", args: [...tsx, `${dir}/redis-parity.mjs`, "--check"] },
  { name: "redis value parity drift", args: [...tsx, `${dir}/redis-value-parity.mjs`, "--check"] },
  { name: "redis console parity drift", args: [...tsx, `${dir}/redis-console-parity.mjs`, "--check"] },
  { name: "mongo parity drift", args: [...tsx, `${dir}/mongo-parity.mjs`, "--check"] },
  { name: "theme palettes drift", args: [`${dir}/theme-palettes.mjs`, "--check"] },
  { name: "inventory", args: [`${dir}/check-inventory.mjs`] },
];

const env = { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json" };
const results = steps.map(({ name, args }) => {
  console.log(`\n== ${name}: node ${args.join(" ")}`);
  const r = spawnSync(process.execPath, args, { cwd: root, env, stdio: "inherit" });
  return { name, ok: r.status === 0 };
});

console.log("\n== summary");
for (const { name, ok } of results) console.log(`${ok ? "ok  " : "FAIL"}  ${name}`);
process.exit(results.every((r) => r.ok) ? 0 : 1);
