import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/structure-ui-parity.json");
const fixture = () => JSON.parse(readFileSync(fixturePath, "utf8"));

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/structure-ui-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

// The sections the P3.4 tasks replay (Task 3: columnGates, columnFields, columnUpdates, identity;
// Task 4: rowOps; Task 5: copyFields; Task 6: indexGates; Task 7: relationGates).
const SECTIONS = ["columnGates", "columnFields", "columnUpdates", "rowOps", "indexGates", "relationGates", "identity", "copyFields", "sourceHashes"];
const LITE = ["mysql", "postgres", "sqlserver", "oracle", "sqlite", "clickhouse", "informix", "firebird", "iris"];

const nonEmpty = (value) => (Array.isArray(value) ? value.length > 0 : value && typeof value === "object" ? Object.keys(value).length > 0 : value !== undefined && value !== null);

test("structure-ui-parity.json has every section, each non-empty", () => {
  const f = fixture();
  assert.equal(f.generatedBy, "scripts/gpui/structure-ui-parity.mjs");
  for (const key of SECTIONS) assert.ok(nonEmpty(f[key]), `section ${key} is missing or empty`);
  assert.ok(nonEmpty(f.columnFields.dialects) && nonEmpty(f.columnFields.widths));
  assert.ok(nonEmpty(f.indexGates.cases) && nonEmpty(f.indexGates.titles));
  assert.ok(nonEmpty(f.identity.cases));
});

test("every Lite dialect is present in columnGates, in edit and create mode", () => {
  const f = fixture();
  assert.deepEqual(f.liteDialects, LITE);
  for (const dialect of LITE) {
    for (const createMode of [false, true]) {
      assert.ok(
        f.columnGates.some((c) => c.dialect === dialect && c.createMode === createMode && c.gates.length > 0),
        `no columnGates case for ${dialect} createMode=${createMode}`,
      );
    }
    assert.ok(f.columnFields.dialects.some((d) => d.dialect === dialect), `no columnFields for ${dialect}`);
    assert.ok(f.indexGates.cases.some((c) => c.dialect === dialect), `no indexGates for ${dialect}`);
    assert.ok(f.relationGates.some((c) => c.dialect === dialect), `no relationGates for ${dialect}`);
    assert.ok(f.copyFields.some((c) => c.dialect === dialect), `no copyFields for ${dialect}`);
    assert.ok(f.rowOps.some((c) => c.dialect === dialect && c.menus), `no rowOps for ${dialect}`);
  }
});

test("the primary key gate is read over keyed, keyless and new corpora", () => {
  const f = fixture();
  const kinds = new Set(f.columnGates.filter((c) => c.dialect === "oracle").map((c) => c.corpus));
  assert.deepEqual([...kinds].sort(), ["keyed", "keyless", "new"]);
});

test("the 2^7 concurrent availability inputs are all present", () => {
  const f = fixture();
  assert.equal(f.indexGates.titles.length, 128);
  assert.equal(new Set(f.indexGates.titles.map((c) => JSON.stringify(c.input))).size, 128);
});

// P3.4 review B5: the rowOps rows hold a dropped row and new rows, so the Restore menu and a drop
// that would cross a dimmed row are replayed.
test("rowOps replays Restore and a drop across a dropped row", () => {
  const f = fixture();
  const withMenus = f.rowOps.filter((c) => c.menus);
  const restores = withMenus.flatMap((c) => c.menus.flatMap((m) => m.items)).filter((item) => item.label === "structureEditor.restore");
  assert.ok(restores.length > 0, "a Restore entry");
  const crossing = withMenus.some((c) =>
    c.canDrop.some(({ source, insertion, result }) => {
      if (!Number.isInteger(source) || source < 0 || source >= c.columns.length || insertion < 0 || insertion > c.columns.length) return false;
      const [from, to] = insertion < source ? [insertion, source] : [source + 1, insertion];
      return !c.columns[source].markedForDrop && c.columns.slice(from, to).some((column) => column.markedForDrop) && result === false;
    }),
  );
  assert.ok(crossing, "a canDrop case crossing a markedForDrop row");
  assert.ok(
    withMenus.some((c) => c.columns.some((column) => column.original) && c.columns.some((column) => !column.original)),
    "new rows mixed with existing ones",
  );
});

test("structure-ui-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of structure-ui-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/structure-ui-parity.mjs"', '"generatedBy": "scripts/gpui/structure-ui-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
