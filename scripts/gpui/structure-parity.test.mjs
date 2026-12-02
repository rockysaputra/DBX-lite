import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/structure-parity.json");
const fixture = () => JSON.parse(readFileSync(fixturePath, "utf8"));

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/structure-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

// The sections plan docs/superpowers/plans/2026-11-19-gpui-p3-3-structure-engine.md replays.
const SECTIONS = ["capabilities", "metadataCapabilities", "harvest", "dataTypes", "sfc", "concurrent", "helpers", "templates", "draftSamples"];
// The modules the harvest records (structure-parity.mjs HARVESTED), and the specs it runs.
const MODULES = [
  "lib/table/tableStructureCapabilities.ts",
  "lib/table/tableMetadataCapabilities.ts",
  "lib/table/tableStructureEditorState.ts",
  "lib/table/tableStructureMetadataLoading.ts",
  "lib/table/mysqlDataTypeHelp.ts",
  "lib/table/postgresDataTypeHelp.ts",
  "lib/table/sqliteDataTypeHelp.ts",
  "lib/table/mysqlTableEngine.ts",
  "lib/table/mysqlTableCollation.ts",
  "lib/table/mysqlAutoIncrementCounter.ts",
  "lib/table/constraintPresentation.ts",
  "lib/database/createDatabaseCharsetOptions.ts",
];
const SPECS = [
  "table/tableStructureCapabilities.spec.ts",
  "tableMetadataCapabilities.spec.ts",
  "table/tableStructureEditorState.spec.ts",
  "table/tableStructureEditorState.geometry.spec.ts",
  "table/mysqlDataTypeHelp.spec.ts",
  "table/postgresDataTypeHelp.spec.ts",
  "table/sqliteDataTypeHelp.spec.ts",
  "table/mysqlTableEngine.spec.ts",
  "table/mysqlTableCollation.spec.ts",
  "table/mysqlAutoIncrementCounter.spec.ts",
  "table/tableStructureMetadataLoading.spec.ts",
  "database/createDatabaseCharsetOptions.spec.ts",
  "constraintPresentation.spec.ts",
];

const nonEmpty = (value) => (Array.isArray(value) ? value.length > 0 : value && typeof value === "object" ? Object.keys(value).length > 0 : value !== undefined && value !== null);

test("structure-parity.json has every section, each non-empty", () => {
  const f = fixture();
  assert.equal(f.generatedBy, "scripts/gpui/structure-parity.mjs");
  for (const key of SECTIONS) assert.ok(nonEmpty(f[key]), `section ${key} is missing or empty`);
  for (const [section, keys] of Object.entries({
    capabilities: ["cases", "helpers"],
    dataTypes: ["keys", "aliases", "perType", "help"],
    sfc: ["sameList", "sameText", "changeDetection", "perConnection", "mergeDataTypeOptions", "primarySqlOperation", "postgresListRolesSql", "structureDensityMetrics", "widths", "isSyntheticContextMenuClick", "sourceHashes"],
    concurrent: ["availability", "names", "normalize", "timeouts", "joinSqlStatementsForScript"],
    templates: ["cases", "databaseTypes"],
  })) {
    for (const key of keys) assert.ok(nonEmpty(f[section][key]), `${section}.${key} is missing or empty`);
  }
});

test("every harvested fn belongs to a listed module, and every spec contributed", () => {
  const f = fixture();
  assert.deepEqual([...f.harvestedModules].sort(), [...MODULES].sort());
  for (const c of f.harvest) assert.ok(MODULES.includes(c.module), `${c.fn} recorded from unlisted module ${c.module}`);
  for (const spec of SPECS) assert.ok(f.harvest.some((c) => c.test.startsWith(`${spec} > `)), `no harvested case from ${spec}`);
  assert.ok(!f.harvest.some((c) => c.fn === "buildMysqlAutoIncrementCounterStatement"), "the async builder is hand-ported, not recorded");
  // createId results ride along with the copy / clone builders.
  const withIds = f.harvest.filter((c) => c.fn === "createCopiedColumnDrafts" || c.fn === "cloneColumnDraftAsNew");
  assert.ok(withIds.length > 0 && withIds.every((c) => Array.isArray(c.createIds)));
});

test("capabilities cover every manifest database type", () => {
  const f = fixture();
  const types = new Set(f.databaseTypes);
  assert.ok(types.size > 50);
  const covered = new Set(f.capabilities.cases.map((c) => c.databaseType));
  for (const t of types) {
    assert.ok(covered.has(t), `no capabilities case for ${t}`);
    assert.ok(f.capabilities.helpers.some((h) => h.databaseType === t), `no helper row for ${t}`);
    assert.ok(f.metadataCapabilities.some((m) => m.databaseType === t), `no metadata capabilities for ${t}`);
  }
  // Native SQLite and the PostgreSQL version rule are both present.
  assert.ok(f.capabilities.cases.some((c) => c.databaseType === "sqlite" && c.connectionDatabaseType === "sqlite" && c.caps.alterStrategy === "sqlite-rebuild"));
  assert.ok(f.capabilities.cases.some((c) => c.databaseType === "postgres" && c.productVersion === "9.6.3" && c.caps.indexInclude === false));
  // 2^7 concurrent availability inputs.
  assert.equal(f.concurrent.availability.length, 128);
});

test("draft sample identity seed/increment are numbers, as the Vue UI stores them (TSE:4806)", () => {
  const f = fixture();
  let checked = 0;
  for (const sample of f.draftSamples) {
    for (const column of sample.draft.columns ?? []) {
      const identity = column.extra?.identity;
      if (!identity) continue;
      for (const key of ["seed", "increment"]) {
        if (identity[key] === undefined || identity[key] === null) continue;
        assert.equal(typeof identity[key], "number", `${sample.name ?? "sample"}: extra.identity.${key} must be a number`);
        checked += 1;
      }
    }
  }
  assert.ok(checked > 0, "no draft sample carries an identity seed or increment");
});

test("structure-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of structure-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/structure-parity.mjs"', '"generatedBy": "scripts/gpui/structure-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
