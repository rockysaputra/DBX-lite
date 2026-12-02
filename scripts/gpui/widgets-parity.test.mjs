import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const fixturePath = join(root, "crates/dbx-gpui/tests/fixtures/widgets-parity.json");

const runCheck = (against) =>
  spawnSync(process.execPath, ["--import", "tsx", "scripts/gpui/widgets-parity.mjs", "--check"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json", ...(against ? { GPUI_CHECK_AGAINST: against } : {}) },
  });

// The sections the widget tests replay (P5.1 Task 1: json_source.rs; Task 4: value_view.rs, hex_viewer.rs).
// Later P5.x plans add theirs.
const JSON_SOURCE_KEYS = ["harvest", "format", "decode", "mapDisplayToRaw"];
const SPECS = ["safeJsonFormat.spec.ts"];

test("widgets-parity.json has every non-empty section the Rust tests replay", () => {
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8"));
  assert.equal(fixture.generatedBy, "scripts/gpui/widgets-parity.mjs");
  for (const key of JSON_SOURCE_KEYS) assert.ok(fixture.jsonSource[key].length > 0, `empty or missing jsonSource.${key}`);
  for (const spec of SPECS) assert.ok(fixture.jsonSource.harvest.some((c) => c.test.startsWith(spec)), `no harvested case from ${spec}`);
  for (const fn of ["formatJsonSource", "decodeJsonUnicodeEscapes", "mapDisplayToRaw"]) {
    assert.ok(fixture.jsonSource.harvest.some((c) => c.fn === fn), `no harvested ${fn} call`);
  }
  assert.ok(fixture.jsonSource.format.some((c) => c.error) && fixture.jsonSource.format.some((c) => typeof c.result === "string"));
  assert.ok(fixture.jsonSource.format.length >= 80, "40 inputs, two indents each");
  assert.ok(fixture.jsonSource.decode.length >= 20);
});

const VALUE_VIEW_KEYS = ["harvest", "details", "preferred", "sanitize", "tree", "hex"];
const VALUE_VIEW_SPEC = "redisValuePresentation.spec.ts";

test("widgets-parity.json has every non-empty valueView section and the spec calls", () => {
  const { valueView } = JSON.parse(readFileSync(fixturePath, "utf8"));
  for (const key of VALUE_VIEW_KEYS) assert.ok(valueView[key].length > 0, `empty or missing valueView.${key}`);
  assert.ok(valueView.details.length >= 60, "60 detail inputs");
  assert.ok(valueView.preferred.length >= 20, "20 preference pairs");
  assert.ok(valueView.sanitize.length >= 15, "15 sanitize inputs");
  assert.ok(valueView.tree.length >= 25, "25 yaml/xml values");
  assert.deepEqual(valueView.hex.map((c) => c.size), [0, 1, 15, 16, 17, 300]);
  for (const c of valueView.harvest) assert.ok(c.test.includes(VALUE_VIEW_SPEC), `harvested call from ${c.test}`);
  for (const fn of ["formatRedisMemberDetail", "sanitizeRedisDisplayText", "preferredRedisValueFormat", "jsonToYamlText", "jsonToXmlText"]) {
    assert.ok(valueView.harvest.some((c) => c.fn === fn), `no harvested ${fn} call`);
  }
  // Every view of the switcher is recorded for every detail.
  for (const d of valueView.details) assert.equal(d.views.length, 9, d.label);
  // Order-sensitive objects are stored as JSON text (the fixture writer sorts keys).
  assert.ok(valueView.details.some((d) => d.kind === "value" && typeof d.input.$json === "string"));
});

test("widgets-parity.json matches the Vue sources (--check)", () => {
  const r = runCheck();
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("a one-byte edit of widgets-parity.json fails --check", () => {
  const original = readFileSync(fixturePath, "utf8");
  const dir = mkdtempSync(join(tmpdir(), "gpui-tamper-"));
  const copy = join(dir, "tampered");
  try {
    writeFileSync(copy, original.replace('"generatedBy": "scripts/gpui/widgets-parity.mjs"', '"generatedBy": "scripts/gpui/widgets-parity.mjS"'));
    const r = runCheck(copy);
    assert.equal(r.status, 1, r.stdout + r.stderr);
    assert.match(r.stderr, /stale or missing/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
