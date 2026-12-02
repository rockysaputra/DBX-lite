#!/usr/bin/env node
// Records how the Vue DataGrid classifies column types, picks cell text colours, paints its
// surfaces and renders cell text, as replayable cases for the GPUI grid
// (crates/dbx-gpui/tests/grid_parity.rs). Every output comes from the real Vue modules
// (paths relative to apps/desktop/src):
//
// - typeKind:  lib/dataGrid/dataGridColumnType.ts `resolveDataGridTypeVisualKind`. The inputs are
//   every name in every `new Set([...])` of that file (read from the source, so a new name is
//   picked up), plus wrappers, parameterised and database-specific types.
// - isNumeric: the same file's `isNumericColumnType` (right alignment, DG:2013-2017).
// - textRole:  lib/dataGrid/dataGridCellTextVisual.ts `resolveDataGridCellTextRole`, all 2^7
//   combinations of the states the read-only grid has (kind: integer or unknown).
// - typeColors: lib/dataGrid/dataGridTypeColorScheme.ts `DEFAULT_DATA_GRID_TYPE_COLORS_LIGHT/_DARK`,
//   plus the dark column-tooltip hues read from styles/globals.css (`.dark .dbx-column-info-tooltip`).
// - paint: lib/dataGrid/dataGridPaintTheme.ts `resolveDataGridPaintTheme` with `getVar` reading the
//   grid root's vars as Tauri's WebKit resolves them: DataGrid.vue's scoped `[data-grid-root]`
//   blocks (:13600-13667) with the `@supports (background: color-mix(...))` block (:13669-13701)
//   applied over the styles/tokens.css theme tokens, each color-mix computed per CSS Color 5
//   (`gridRootVars`). Plus the header fills read from DataGridColumnHeader.vue's scoped style.
// - widths / rowNumberWidth / maxRowNumber: lib/dataGrid/dataGridColumnWidth.ts
//   `calculateDataGridColumnWidth`, `sampleDataGridColumnValues`, `COLUMN_WIDTH_DENSITY_PRESETS` and
//   composables/useDataGridColumnResize.ts `resizeDataGridColumnWidth`,
//   `dataGridRowNumberColumnWidth`, `resolveDataGridMaxRowNumber`.
// - layoutScopeKey / layoutParse: lib/dataGrid/dataGridColumnLayoutStorage.ts
//   (`dataGridColumnLayoutScopeKey`, `loadDataGridColumnLayout`, `saveDataGridColumnLayout`,
//   `loadDataGridColumnFrozenCount`) over an in-memory localStorage.
// - allNull: lib/dataGrid/dataGridColumnVisibility.ts `allNullColumnIndexes`.
// - columnOrder: composables/useDataGridColumnLayout.ts `useDataGridColumnLayoutState` run in a
//   Vue effect scope, driven by the column menu / header drag operations; records the visible
//   columns, the frozen count and what it saved.
// - cellText: lib/dataGrid/cellValue.ts `displayCellValue` / `limitDataGridCellDisplay` /
//   `firstLineCellDisplayValue` and binaryCellDownload.ts `binaryCellDisplayText`, composed as
//   DataGrid.vue `formatCell` (:6197) and the cell template (:12935) do. Each input is the cell
//   JSON as dbx-core holds it; before Vue sees it, the transport rule of dbx-core's
//   `impl Serialize for QueryResult` / `JsSafeCell` (crates/dbx-core/src/types.rs:444-575) is
//   applied: an integer that fits i64/u64 but lies outside ±(2^53 - 1) becomes its decimal string,
//   at any depth. Then JSON.parse semantics (JS numbers) apply, as in the webview.
// - selection: composables/useDataGridSelection.ts driven by click / Shift / Cmd, gutter, header
//   and select-all scripts (document mouse listeners stubbed), each step's state plus the
//   canvas selection paint (lib/dataGrid/dataGridSelectionFrames.ts, canvasDataGridRenderer.ts:512).
// - navigation: lib/dataGrid/dataGridNavigation.ts `navigateDataGridCell`, `dataGridRowScrollTop`,
//   `dataGridPageScrollTop`.
// - summary: lib/dataGrid/gridSelection.ts `summarizeSelection`, `formatSelectionAggregate`,
//   `formatSelectionAverage` (per app locale).
// - copyPreference: lib/dataGrid/dataGridCopyExtractor.ts `resolveDataGridCopyPreference`.
// - copy: composables/useDataGridExtractor.ts `copyWithExtractor` / `copyWithPreference` over a
//   selection; records the `DataGridExtractRequest` it sends to `extractDataGridSelection` (or
//   that it sent none).
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/grid-parity.mjs [--check]
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { readCurrent } from "./check-source.mjs";
import { exportedNames, runInSetup, stubModules } from "./parity-harness.mjs";

// The copy cases run the real useDataGridExtractor; its backend call and toasts are recorded
// (the stubs must be in place before the first Vue import).
stubModules({
  "lib/backend/api.ts": { names: exportedNames("lib/backend/api.ts") },
  "composables/useToast.ts": { names: ["useToast"] },
});

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const src = join(root, "apps/desktop/src");
export const OUTPUT = join(root, "crates/dbx-gpui/tests/fixtures/grid-parity.json");

const vue = (path) => import(pathToFileURL(join(src, path)).href);

/** Names in every `new Set([...])` literal of dataGridColumnType.ts. */
function columnTypeSetNames() {
  const text = readFileSync(join(src, "lib/dataGrid/dataGridColumnType.ts"), "utf8");
  const names = new Set();
  for (const [, body] of text.matchAll(/new Set\(\[([\s\S]*?)\]\)/g)) {
    for (const [, name] of body.matchAll(/"([^"]*)"/g)) names.add(name);
  }
  if (names.size < 100) throw new Error(`expected the type-name sets in dataGridColumnType.ts, found ${names.size} names`);
  return [...names];
}

const EXTRA_TYPES = [
  "Nullable(Int64)",
  "LowCardinality(String)",
  "LowCardinality(Nullable(String))",
  "Nullable(Decimal(18, 4))",
  "Array(UInt8)",
  "Array(Nullable(String))",
  "int4[]",
  "text[][]",
  "_int4",
  "_text",
  "_",
  "timestamp with time zone",
  "timestamp without time zone",
  "timestamp(3) without time zone",
  "timestamp(6) with time zone",
  "time with time zone",
  "time without time zone",
  "timestamp_ltz",
  "double precision",
  "int unsigned",
  "BIGINT UNSIGNED",
  "bigint(20) unsigned",
  "decimal(10,2)",
  "NUMERIC(38, 0)",
  "enum('a','b')",
  "set('x','y')",
  "varchar(255)",
  "VARCHAR2(4000 CHAR)",
  "character varying",
  "character varying(64)",
  "national character varying(10)",
  "bit varying",
  "bit(1)",
  "  integer  ",
  "INTEGER",
  "Map(String, UInt64)",
  "Tuple(a String, b Int8)",
  "FixedString(16)",
  "DateTime64(3, 'UTC')",
  "geometry(Point, 4326)",
  "user_defined_type",
  "",
  "   ",
];

/** Types whose kind depends on the database. */
const DB_TYPES = [
  ["timestamp", "sqlserver"],
  ["rowversion", "sqlserver"],
  ["timestamp", "postgres"],
  ["bit", "postgres"],
  ["bit varying", "postgres"],
  ["bit(8)", "postgres"],
  ["bit", "sqlserver"],
  ["bit", "mysql"],
  ["long", "elasticsearch"],
  ["short", "elasticsearch"],
  ["byte", "elasticsearch"],
  ["long", "easysearch"],
  ["long", "oracle"],
  ["long", undefined],
  ["byte", undefined],
  ["keyword", "elasticsearch"],
  ["int4[]", "postgres"],
  ["timestamp", "mysql"],
];

/** Unsafe-integer rule of dbx-core's QueryResult serializer (`JsSafeCell`), then JSON.parse. */
const MAX_SAFE = 9007199254740991n;
const I64_MIN = -(2n ** 63n);
const U64_MAX = 2n ** 64n - 1n;
export function parseAsTauriReceives(json) {
  return JSON.parse(json, (_key, value, context) => {
    if (typeof value !== "number") return value;
    const source = context?.source;
    if (source === undefined) throw new Error("JSON.parse source text access is required (Node >= 21)");
    if (!/^-?\d+$/.test(source)) return value;
    const int = BigInt(source);
    const fitsI64OrU64 = int >= I64_MIN && int <= U64_MAX;
    return fitsI64OrU64 && (int > MAX_SAFE || int < -MAX_SAFE) ? int.toString() : value;
  });
}

const BLOB_HEX = '"0x7b227469746c65223a22e4b8ade69687227d"';
/** `[name, json as dbx-core holds it, columnType?]`. */
const CELL_TEXT_CASES = [
  ["max safe integer", "9007199254740991"],
  ["min safe integer", "-9007199254740991"],
  ["2^53 + 1", "9007199254740993"],
  ["-2^53", "-9007199254740992"],
  ["i64 max", "9223372036854775807"],
  ["i64 min", "-9223372036854775808"],
  ["u64 max", "18446744073709551615"],
  ["above u64 (stays a JS number)", "18446744073709551616"],
  ["1e23 integer literal", "100000000000000000000000"],
  ["already a string", '"9007199254740993"'],
  ["nested snowflake", '{"snowflake": 1391198305898897409, "safe": 42}'],
  ["nested array", "[9007199254740993]"],
  ["nested u64 and i64 min", '{"a": [18446744073709551615, -9223372036854775808, 7]}'],
  ["nested numbers as JS prints them", "[1.0, 123.4500, -0.0, 1e21, 1.5e-7, 1e20, 0.1]"],
  ["nested above u64", "[18446744073709551616]"],
  ["integer", "42"],
  ["negative integer", "-7"],
  ["zero", "0"],
  ["1.0", "1.0"],
  ["123.4500", "123.4500"],
  ["0.1", "0.1"],
  ["1e21", "1e21"],
  ["1e20", "1e20"],
  ["1.5e-7", "1.5e-7"],
  ["1e-7", "1e-7"],
  ["0.000001", "0.000001"],
  ["-0.0", "-0.0"],
  ["large float", "123456789012345680000"],
  ["NULL", "null"],
  ["true", "true"],
  ["false", "false"],
  ["object key order and nesting", '{"b": 1, "a": [1, "x", null]}'],
  ["empty array", "[]"],
  ["empty object", "{}"],
  ["nested null and booleans", "[null, true, false]"],
  ["nested escapes", '{"q": "a\\"b\\\\c", "nl": "x\\ny", "tab": "\\t", "ctl": "\\u0001", "del": "\\u007f"}'],
  ["nested non-ASCII", '{"cjk": "中文", "emoji": "😀", "slash": "a/b"}'],
  ["multi-line first line", '"first\\nsecond"'],
  ["multi-line leading blank lines", '"\\r\\n  \\nthird\\r\\nfourth"'],
  ["multi-line all blank", '" \\n \\n"'],
  ["string", '"hello"'],
  ["empty string", '""'],
  ["long string capped", JSON.stringify("abcdefghij".repeat(30))],
  ["long array capped", JSON.stringify(Array.from({ length: 200 }, (_, i) => i))],
  ["blob", BLOB_HEX, "BLOB"],
  ["longblob", BLOB_HEX, "longblob"],
  ["bytea", BLOB_HEX, "bytea"],
  ["long raw", BLOB_HEX, "long raw"],
  ["hex in text column", BLOB_HEX, "TEXT"],
  ["hex without column type", BLOB_HEX],
  ["varbinary printable", '"0x6869"', "varbinary(16)"],
  ["binary trailing NUL", '"0x68690000"', "binary(4)"],
  ["varbinary not printable", '"0x00ff"', "varbinary"],
  ["truncated blob hex", '"0x0102..."', "blob"],
  ["blob 1 KB", JSON.stringify(`0x${"ab".repeat(1024)}`), "blob"],
];

function cssRules(css) {
  const rules = new Map();
  const uncommented = css.replace(/\/\*[\s\S]*?\*\//g, "");
  for (const [, selector, body] of uncommented.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const decls = {};
    for (const [, prop, value] of body.matchAll(/([\w-]+)\s*:\s*([^;]+);/g)) {
      decls[prop] = value.replace(/!important/, "").trim();
    }
    for (const one of selector.split(",")) rules.set(one.trim(), decls);
  }
  return rules;
}

function rule(rules, selector, prop) {
  const value = rules.get(selector)?.[prop];
  if (!value) throw new Error(`missing ${selector} { ${prop} }`);
  return value;
}

/** Header fills from DataGridColumnHeader.vue `<style scoped>` (:128-160). */
function headerPaint(isDark) {
  const file = readFileSync(join(src, "components/grid/DataGridColumnHeader.vue"), "utf8");
  const scoped = file.match(/<style scoped>([\s\S]*?)<\/style>/)?.[1];
  if (!scoped) throw new Error("DataGridColumnHeader.vue has no <style scoped>");
  const rules = cssRules(scoped);
  const dark = ".data-grid-header-cell--dark";
  const header = rule(rules, isDark ? dark : ".data-grid-header-cell", "background-color");
  // Light mode: the template's `hover:bg-gray-200` is a Tailwind utility (`@layer utilities`),
  // and the unlayered scoped `.data-grid-header-cell` fill beats every layered rule, so a light
  // header keeps its fill on hover. Dark mode has its own `!important` hover rule.
  const headerHover = isDark ? rule(rules, `${dark}:hover`, "background-color") : header;
  const headerFrozen = rule(rules, isDark ? `${dark}.data-grid-header-cell--frozen` : ".data-grid-header-cell--frozen", "background-color");
  const separator = rule(rules, isDark ? `${dark}.data-grid-header-cell--frozen-separator` : ".data-grid-header-cell--frozen-separator", "border-right");
  const frozenSeparator = separator.match(/(rgba?\([^)]*\)|#[0-9a-f]{3,8})/i)?.[1];
  if (!frozenSeparator) throw new Error(`no colour in frozen separator border: ${separator}`);
  return { header, header_hover: headerHover, header_frozen: headerFrozen, frozen_separator: frozenSeparator };
}

// ---------------------------------------------------------------- color-mix (CSS Color 4/5)
// Tauri's WebKit supports color-mix, so DataGrid.vue's `@supports (background: color-mix(...))`
// block (:13669-13701) decides the live grid fills. Node has no CSS engine and the Vue fallback
// `parseColorMix` mixes every space in sRGB, so the mix is computed here as the spec defines it:
// premultiplied interpolation in the named space (srgb: gamma-encoded channels; oklab: the CSS
// Color 4 sRGB -> XYZ D65 -> LMS -> OKLab matrices), then sRGB clipped and rounded to 8 bits as
// the canvas paints it.
const linearize = (c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
const gammaEncode = (c) => (c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055);
const mul3 = (m, v) => m.map((row) => row[0] * v[0] + row[1] * v[1] + row[2] * v[2]);
const LRGB_TO_XYZ = [
  [506752 / 1228815, 87881 / 245763, 12673 / 70218],
  [87098 / 409605, 175762 / 245763, 12673 / 175545],
  [7918 / 409605, 87881 / 737289, 1001167 / 1053270],
];
const XYZ_TO_LRGB = [
  [12831 / 3959, -329 / 214, -1974 / 3959],
  [-851781 / 878810, 1648619 / 878810, 36519 / 878810],
  [705 / 12673, -2585 / 12673, 705 / 667],
];
const XYZ_TO_LMS = [
  [0.819022437996703, 0.3619062600528904, -0.1288737815209879],
  [0.0329836539323885, 0.9292868615863434, 0.0361446663506424],
  [0.0481771893596242, 0.2642395317527308, 0.6335478284694309],
];
const LMS_TO_XYZ = [
  [1.2268798758459243, -0.5578149944602171, 0.2813910456659647],
  [-0.0405757452148008, 1.112286803280317, -0.0717110580655164],
  [-0.0763729366746601, -0.4214933324022432, 1.5869240198367816],
];
const LMSG_TO_OKLAB = [
  [0.21045426830931, 0.7936177747023054, -0.0040720430116193],
  [1.9779985324311684, -2.42859224204858, 0.450593709617411],
  [0.0259040424655478, 0.7827717124575296, -0.8086757549230774],
];
const OKLAB_TO_LMSG = [
  [1.0, 0.3963377773761749, 0.2158037573099136],
  [1.0, -0.1055613458156586, -0.0638541728258133],
  [1.0, -0.0894841775298119, -1.2914855480194092],
];
const srgbToOklab = (rgb) => mul3(LMSG_TO_OKLAB, mul3(XYZ_TO_LMS, mul3(LRGB_TO_XYZ, rgb.map(linearize))).map(Math.cbrt));
const oklabToSrgb = (lab) => mul3(XYZ_TO_LRGB, mul3(LMS_TO_XYZ, mul3(OKLAB_TO_LMSG, lab).map((v) => v ** 3))).map(gammaEncode);

/** `{ rgb: [0..1] x3, a }` for the colour syntaxes the grid tokens use. */
function parseCssColor(text) {
  const value = text.trim();
  if (value === "transparent") return { rgb: [0, 0, 0], a: 0 };
  const hex = value.match(/^#([0-9a-f]{6})$/i)?.[1];
  if (hex) return { rgb: [0, 2, 4].map((i) => Number.parseInt(hex.slice(i, i + 2), 16) / 255), a: 1 };
  const rgb = value.match(/^rgba?\((.*)\)$/i)?.[1];
  if (rgb) {
    const parts = rgb.replace(/\s*\/\s*/, " / ").split(/[\s,]+/).filter((p) => p && p !== "/");
    const alpha = parts[3] === undefined ? 1 : parts[3].endsWith("%") ? Number.parseFloat(parts[3]) / 100 : Number.parseFloat(parts[3]);
    return { rgb: parts.slice(0, 3).map((p) => Number.parseFloat(p) / 255), a: alpha };
  }
  if (value.startsWith("color-mix(")) return colorMix(value);
  throw new Error(`unsupported colour in a grid token: ${value}`);
}

/** Splits `a, b(c, d), e` at depth-0 commas. */
function topLevelCommas(body) {
  const parts = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < body.length; i++) {
    if (body[i] === "(") depth++;
    if (body[i] === ")") depth--;
    if (body[i] === "," && depth === 0) {
      parts.push(body.slice(start, i).trim());
      start = i + 1;
    }
  }
  parts.push(body.slice(start).trim());
  return parts;
}

/** `color-mix(in srgb|oklab, c1 [p1%], c2 [p2%])` per CSS Color 5 (percent normalisation, premultiplied alpha). */
function colorMix(value) {
  const body = value.match(/^color-mix\((.*)\)$/s)?.[1];
  const [spaceText, firstText, secondText] = topLevelCommas(body ?? "");
  const space = spaceText?.match(/^in\s+(srgb|oklab)$/)?.[1];
  if (!space || !firstText || !secondText) throw new Error(`unsupported color-mix: ${value}`);
  const stop = (text) => {
    const m = text.match(/^(.*?)\s+([0-9.]+)%$/s);
    return m ? { color: parseCssColor(m[1]), p: Number.parseFloat(m[2]) } : { color: parseCssColor(text), p: undefined };
  };
  const a = stop(firstText);
  const b = stop(secondText);
  let p1 = a.p;
  let p2 = b.p;
  if (p1 === undefined && p2 === undefined) [p1, p2] = [50, 50];
  else if (p1 === undefined) p1 = 100 - p2;
  else if (p2 === undefined) p2 = 100 - p1;
  const sum = p1 + p2;
  const alphaMultiplier = sum < 100 ? sum / 100 : 1;
  const [t1, t2] = [p1 / sum, p2 / sum];
  const coords = (c) => (space === "oklab" ? srgbToOklab(c.rgb) : c.rgb);
  const ca = coords(a.color);
  const cb = coords(b.color);
  const alpha = a.color.a * t1 + b.color.a * t2;
  const mixed = ca.map((v, i) => (alpha === 0 ? 0 : (v * a.color.a * t1 + cb[i] * b.color.a * t2) / alpha));
  return { rgb: space === "oklab" ? oklabToSrgb(mixed) : mixed, a: alpha * alphaMultiplier };
}

/** As `dataGridPaintTheme.ts` `formatRgb` prints it, after the canvas's 8-bit clip. */
function formatColor({ rgb, a }) {
  const [r, g, b] = rgb.map((c) => Math.round(Math.min(1, Math.max(0, c)) * 255));
  return a < 1 ? `rgba(${r}, ${g}, ${b}, ${Number(Math.min(1, Math.max(0, a)).toFixed(3))})` : `rgb(${r}, ${g}, ${b})`;
}

/** Text of the brace block that starts at `open` (the `{`). */
function braceBlock(text, open) {
  let depth = 0;
  for (let i = open; i < text.length; i++) {
    if (text[i] === "{") depth++;
    if (text[i] === "}" && --depth === 0) return text.slice(open + 1, i);
  }
  throw new Error("unbalanced braces");
}

/**
 * `getVar` as `resolveDataGridPaintTheme` sees it inside Tauri: the grid root's custom properties
 * (DataGrid.vue `<style scoped>`, with the color-mix `@supports` block applied) over the
 * tokens.css theme tokens, `var()` resolved and every color-mix computed.
 */
function gridRootVars(isDark) {
  const file = readFileSync(join(src, "components/grid/DataGrid.vue"), "utf8");
  const style = file.match(/<style scoped>([\s\S]*?)<\/style>/)?.[1]?.replace(/\/\*[\s\S]*?\*\//g, "");
  if (!style) throw new Error("DataGrid.vue has no <style scoped>");
  const supportsAt = style.indexOf("@supports (background: color-mix(");
  if (supportsAt < 0) throw new Error("DataGrid.vue lost its color-mix @supports block");
  const supportsBody = braceBlock(style, style.indexOf("{", supportsAt));
  const base = cssRules(style.replace(supportsBody, ""));
  const supports = cssRules(supportsBody);
  const tokens = cssRules(readFileSync(join(src, "styles/tokens.css"), "utf8"));
  const root = "[data-grid-root]";
  const dark = "[data-grid-root].data-grid--dark";
  // Cascade: the dark selectors (0,3,0 once scoped) beat the light ones (0,2,0); inside one
  // specificity the @supports block comes later and wins.
  const layers = isDark
    ? [supports.get(dark), base.get(dark), supports.get(root), base.get(root), tokens.get(".dark"), tokens.get(":root")]
    : [supports.get(root), base.get(root), tokens.get(":root")];
  const raw = (name) => layers.find((decls) => decls?.[name] !== undefined)?.[name] ?? "";
  const resolve = (value, depth = 0) => {
    if (depth > 6) throw new Error(`var() cycle in ${value}`);
    return value.replace(/var\(\s*(--[\w-]+)\s*\)/g, (_m, name) => resolve(raw(name), depth + 1));
  };
  return (name) => {
    const value = resolve(raw(name)).trim();
    return value.startsWith("color-mix(") ? formatColor(colorMix(value)) : value;
  };
}

/** `.dark .dbx-column-info-tooltip` type hues in styles/globals.css (:104-116). */
function darkTooltipColors(keys) {
  const css = readFileSync(join(src, "styles/globals.css"), "utf8");
  const decls = cssRules(css).get(".dark .dbx-column-info-tooltip");
  if (!decls) throw new Error("globals.css has no `.dark .dbx-column-info-tooltip` block");
  return Object.fromEntries(
    keys.map((key) => {
      const value = decls[`--data-grid-type-${key}-fg`];
      if (!value) throw new Error(`tooltip colour for ${key} missing`);
      return [key, value];
    }),
  );
}

function sortKeys(value) {
  if (Array.isArray(value)) return value.map(sortKeys);
  if (value && typeof value === "object") {
    return Object.fromEntries(
      Object.keys(value)
        .sort()
        .map((key) => [key, sortKeys(value[key])]),
    );
  }
  return value;
}

// ---------------------------------------------------------------- widths and column layout

/** An in-memory `localStorage` for the layout storage module (safeStorage.ts reads `globalThis.localStorage`). */
function installLocalStorage() {
  const items = new Map();
  const storage = {
    getItem: (key) => (items.has(key) ? items.get(key) : null),
    setItem: (key, value) => void items.set(key, String(value)),
    removeItem: (key) => void items.delete(key),
    clear: () => items.clear(),
  };
  Object.defineProperty(globalThis, "localStorage", { value: storage, configurable: true, writable: true });
  return storage;
}

/** Runs `fn` with `console.warn` silenced (the layout parser warns on bad JSON). */
function quietly(fn) {
  const warn = console.warn;
  console.warn = () => {};
  try {
    return fn();
  } finally {
    console.warn = warn;
  }
}

const WIDTH_HEADER = "customer_name";
const WIDTH_VALUES = ['"Alice"', '"Bob"', "null", "12345", "true", '{"a": 1.0}'];
const VARIED_VALUES = Array.from({ length: 20 }, (_, i) => JSON.stringify("v".repeat(i + 1)));

/** `[name, header, value JSON list, options]` for `calculateDataGridColumnWidth`. */
function widthCases() {
  const cases = [];
  for (const density of ["compact", "standard", "comfortable"]) {
    for (const compact of [true, false]) {
      cases.push([`${density} compact=${compact} header only`, WIDTH_HEADER, [], { density, compact }]);
      cases.push([`${density} compact=${compact} values`, WIDTH_HEADER, WIDTH_VALUES, { density, compact }]);
      cases.push([`${density} compact=${compact} auto-fit`, WIDTH_HEADER, WIDTH_VALUES, { density, compact, autoFit: true }]);
    }
    cases.push([`${density} index icon`, "id", ['"x"'], { density, compact: true, indexIcon: true }]);
    cases.push([`${density} CJK header`, "顧客名前", ["1"], { density, compact: true }]);
    cases.push([`${density} 80-char value`, "id", [JSON.stringify("x".repeat(80))], { density, compact: true }]);
    cases.push([`${density} 80-char value auto-fit`, "id", [JSON.stringify("x".repeat(80))], { density, compact: true, autoFit: true }]);
    cases.push([`${density} 200-char value auto-fit (1200 cap)`, "id", [JSON.stringify("x".repeat(200))], { density, compact: true, autoFit: true }]);
    cases.push([`${density} NULL-only column`, "nothing", ["null", "null"], { density, compact: true }]);
    cases.push([`${density} percentile`, "p", VARIED_VALUES, { density, compact: true }]);
    cases.push([`${density} percentile auto-fit`, "p", VARIED_VALUES, { density, compact: true, autoFit: true }]);
    cases.push([`${density} measured header`, WIDTH_HEADER, ['"Alice"'], { density, compact: false, measured: 97 }]);
  }
  cases.push(["header capped at 500", "h".repeat(70), [], { density: "standard", compact: false }]);
  cases.push(["non-ASCII header and emoji", "émoji😀", [], { density: "standard", compact: true }]);
  cases.push(["UTF-16 length of an emoji value", "e", [JSON.stringify("😀".repeat(12))], { density: "standard", compact: true }]);
  cases.push(["nested JSON prints like JS", "j", ['{"x": 1.0, "y": [1e21, 0.10]}'], { density: "comfortable", compact: true }]);
  cases.push(["unsafe integer arrives as a string", "n", ["9007199254740993", "-9223372036854775808"], { density: "comfortable", compact: true }]);
  cases.push(["float above u64 stays a JS number", "n", ["100000000000000000000000"], { density: "comfortable", compact: true }]);
  cases.push(["booleans", "b", ["true", "false"], { density: "comfortable", compact: true }]);
  cases.push(["more values than sampleRows", "s", [...Array.from({ length: 50 }, () => '"a"'), ...Array.from({ length: 10 }, () => JSON.stringify("z".repeat(40)))], { density: "comfortable", compact: true }]);
  return cases;
}

async function widthFixture() {
  const CW = await vue("lib/dataGrid/dataGridColumnWidth.ts");
  const UR = await vue("composables/useDataGridColumnResize.ts");
  const cases = widthCases().map(([name, header, values, o]) => {
    const sampleValues = values.map((json) => parseAsTauriReceives(json));
    const width = CW.calculateDataGridColumnWidth({
      columnName: header,
      sampleValues,
      density: o.density,
      compactColumnHeaderActions: o.compact,
      hasIndexIndicator: !!o.indexIcon,
      headerTextWidth: o.measured,
      ...(o.autoFit ? { maxWidth: CW.DATA_GRID_COL_AUTO_FIT_MAX_WIDTH, valueTextLimit: CW.DATA_GRID_AUTO_FIT_VALUE_TEXT_LIMIT, includeValues: true } : {}),
    });
    return { name, header, values, density: o.density, compact: o.compact, indexIcon: !!o.indexIcon, autoFit: !!o.autoFit, ...(o.measured !== undefined ? { measured: o.measured } : {}), width };
  });
  const samples = [
    [5, 50],
    [50, 50],
    [51, 50],
    [10, 5],
    [10, 0],
    [0, 30],
    [100, 30],
  ].map(([rowCount, sample]) => {
    const rows = Array.from({ length: rowCount }, (_, i) => [i]);
    return { rowCount, sample, indexes: CW.sampleDataGridColumnValues(rows, 0, sample) };
  });
  const presets = Object.fromEntries(Object.entries(CW.COLUMN_WIDTH_DENSITY_PRESETS));
  const resize = [
    [100, -70],
    [100, 12.5],
    [60, 0],
    [200, 300],
  ].map(([start, dx]) => ({ start, dx, width: UR.resizeDataGridColumnWidth(start, dx) }));
  const rowNumberWidth = [];
  for (const max of [1, 9999, 10000, 1234567, 0]) {
    for (const fontSize of [12, 13, 16]) rowNumberWidth.push({ max, fontSize, width: UR.dataGridRowNumberColumnWidth(max, fontSize) });
  }
  for (const measured of [37.2, 0, 41]) rowNumberWidth.push({ max: 10000, fontSize: 13, measured, width: UR.dataGridRowNumberColumnWidth(10000, 13, () => measured) });
  const maxRowNumber = [
    { infinite: false, allLoaded: false, page: 3, pageSize: 100, rows: 100 },
    { infinite: false, allLoaded: false, page: 3, pageSize: 100, rows: 7 },
    { infinite: false, allLoaded: false, page: 1, pageSize: 100, rows: 0 },
    { infinite: false, allLoaded: false, page: 0, pageSize: 100, rows: 5 },
    { infinite: false, allLoaded: false, page: 2, pageSize: 0, rows: 5 },
    { infinite: true, allLoaded: false, page: 3, pageSize: 100, rows: 250 },
    { infinite: false, allLoaded: true, page: 3, pageSize: 100, rows: 0 },
  ].map((c) => ({ ...c, max: UR.resolveDataGridMaxRowNumber({ infiniteScroll: c.infinite, allRowsLoaded: c.allLoaded, currentPage: c.page, pageSize: c.pageSize, rowCount: c.rows }) }));
  return { widths: { cases, samples, presets, resize }, rowNumberWidth, maxRowNumber };
}

const SCOPE = "scope";

/** `[name, columns, sourceColumns, rows JSON, options]` replayed through the real `useDataGridColumnLayoutState`. */
const COLUMN_ORDER_CASES = [
  ["move with a hidden column", ["a", "b", "c", "d", "e"], null, "[]", { ops: [{ op: "toggle", col: 1 }, { op: "move", from: 0, to: 2 }] }],
  ["move to the end", ["a", "b", "c", "d"], null, "[]", { ops: [{ op: "move", from: 1, to: 9 }] }],
  ["move back to the default order clears the keys", ["a", "b", "c"], null, "[]", { ops: [{ op: "move", from: 0, to: 2 }, { op: "move", from: 2, to: 0 }] }],
  ["reset a stored order", ["a", "b", "c"], null, "[]", { stored: { version: 1, orderKeys: ["c\u00000", "a\u00000"], hiddenKeys: [] }, ops: [{ op: "reset" }] }],
  ["unknown stored keys are merged", ["a", "b", "c"], null, "[]", { stored: { version: 1, orderKeys: ["gone\u00000", "c\u00000", "old\u00000", "a\u00000"], hiddenKeys: ["x\u00000"] }, ops: [{ op: "move", from: 2, to: 0 }, { op: "toggle", col: 0 }] }],
  ["legacy stored order", ["a", "b"], null, "[]", { stored: { version: 1, columnSignature: "a\u00000\u0000b\u00000", order: ["b\u00000", "a\u00000"] }, ops: [] }],
  ["legacy order with another signature is ignored", ["a", "b"], null, "[]", { stored: { version: 1, columnSignature: "x", order: ["b\u00000", "a\u00000"] }, ops: [] }],
  ["stored hidden keys", ["a", "b", "c"], null, "[]", { stored: { version: 1, orderKeys: [], hiddenKeys: ["b\u00000", "c\u00000"] }, ops: [{ op: "toggle", col: 2 }] }],
  ["every stored key hidden keeps the first column", ["a", "b"], null, "[]", { stored: { version: 1, hiddenKeys: ["a\u00000", "b\u00000"] }, ops: [] }],
  ["the last visible column cannot be hidden", ["a", "b"], null, "[]", { ops: [{ op: "toggle", col: 0 }, { op: "toggle", col: 1 }] }],
  ["invert", ["a", "b", "c"], null, "[]", { ops: [{ op: "toggle", col: 1 }, { op: "invert" }] }],
  ["invert with nothing hidden keeps the first", ["a", "b", "c"], null, "[]", { ops: [{ op: "invert" }] }],
  ["show all", ["a", "b", "c"], null, "[]", { stored: { version: 1, hiddenKeys: ["a\u00000", "gone\u00000"] }, ops: [{ op: "showAll" }] }],
  ["duplicate names and source columns", ["id", "id", "", "name"], ["", "t.id", null, "id"], "[]", { ops: [{ op: "toggle", col: 2 }, { op: "move", from: 2, to: 0 }] }],
  ["all-NULL columns hidden", ["a", "b", "c"], null, "[[1, null, null], [2, null, 3]]", { hideNull: true, ops: [] }],
  ["all-NULL then shown by hand", ["a", "b", "c"], null, "[[1, null, null], [2, null, 3]]", { hideNull: true, ops: [{ op: "toggle", col: 1 }, { op: "nullHidden", hide: false }, { op: "nullHidden", hide: true }] }],
  ["every column all-NULL keeps one", ["a", "b"], null, "[[null, null]]", { ops: [{ op: "nullHidden", hide: true }] }],
  ["freeze then hide clamps the frozen count", ["a", "b", "c", "d"], null, "[]", { ops: [{ op: "freeze", display: 2 }, { op: "toggle", col: 0 }, { op: "toggle", col: 1 }] }],
  ["freeze and unfreeze", ["a", "b", "c"], null, "[]", { ops: [{ op: "freeze", display: 1 }, { op: "unfreeze" }] }],
  ["stored frozen count above the visible count", ["a", "b"], null, "[]", { storedFrozen: { version: 1, frozenCount: 5 }, ops: [] }],
  ["stored bare frozen number", ["a", "b", "c"], null, "[]", { storedFrozen: 2, ops: [{ op: "toggle", col: 2 }] }],
];

async function columnLayoutFixture(storage) {
  const { effectScope, ref, nextTick } = await import("vue");
  const order = await vue("lib/dataGrid/dataGridColumnOrder.ts");
  const visibility = await vue("lib/dataGrid/dataGridColumnVisibility.ts");
  const layoutStorage = await vue("lib/dataGrid/dataGridColumnLayoutStorage.ts");
  const { useDataGridColumnLayoutState } = await vue("composables/useDataGridColumnLayout.ts");

  const columnOrder = [];
  for (const [name, columns, sourceColumnsRaw, rowsJson, options] of COLUMN_ORDER_CASES) {
    storage.clear();
    const sourceColumns = sourceColumnsRaw?.map((c) => c ?? undefined);
    const rows = parseAsTauriReceives(rowsJson);
    const keys = order.uniqueDataGridColumnOrderKeys(columns, sourceColumns);
    const displayable = columns.map((_, i) => i);
    const allNull = visibility.allNullColumnIndexes(rows, displayable);
    if (options.stored) storage.setItem(`dbx-data-grid-column-layout:${SCOPE}`, JSON.stringify(options.stored));
    if (options.storedFrozen !== undefined) storage.setItem(`dbx-data-grid-frozen-columns:${SCOPE}`, JSON.stringify(options.storedFrozen));
    const hide = ref(!!options.hideNull);
    const scope = effectScope();
    const state = scope.run(() =>
      useDataGridColumnLayoutState({
        columns: () => columns,
        sourceColumns: () => sourceColumns,
        displayableColumnIndexes: () => displayable,
        allNullColumnIndexes: () => allNull,
        columnOrderKeys: () => keys,
        layoutScopeKey: () => SCOPE,
        tableScopeKey: () => "",
        hideNullColumns: hide,
        onHideNullColumnsChange: (value) => {
          hide.value = value;
        },
      }),
    );
    await nextTick();
    for (const op of options.ops) {
      if (op.op === "toggle") state.toggleColumnVisibility(op.col);
      else if (op.op === "invert") state.invertColumnVisibility();
      else if (op.op === "showAll") state.showAllColumns();
      else if (op.op === "reset") state.resetColumnOrder();
      else if (op.op === "freeze") state.freezeToColumn(op.display);
      else if (op.op === "unfreeze") state.unfreezeAllColumns();
      else if (op.op === "nullHidden") hide.value = op.hide;
      else if (op.op === "move") {
        // The header drag path (`stopColumnHeaderDrag`): moveVisibleColumnIndex, then persistColumnOrder.
        if (op.from !== op.to) {
          state.persistColumnOrder(
            order.moveVisibleColumnIndex({ orderedIndexes: state.orderedDisplayableColumnIndexes.value, hiddenIndexes: state.hiddenColumnIndexes.value, fromVisibleIndex: op.from, toVisibleIndex: op.to }),
          );
        }
      } else throw new Error(`unknown op ${op.op}`);
      await nextTick();
    }
    const visible = [...state.visibleColumnIndexes.value];
    const frozen = state.frozenColumnCount.value;
    scope.stop(); // flushes a pending layout save
    const saved = quietly(() => layoutStorage.loadDataGridColumnLayout(SCOPE, keys)) ?? { orderKeys: [], hiddenKeys: [] };
    columnOrder.push({
      name,
      columns,
      ...(sourceColumnsRaw ? { sourceColumns: sourceColumnsRaw } : {}),
      rows: rowsJson,
      ...(options.stored ? { stored: JSON.stringify(options.stored) } : {}),
      ...(options.storedFrozen !== undefined ? { storedFrozen: JSON.stringify(options.storedFrozen) } : {}),
      hideNull: !!options.hideNull,
      ops: options.ops,
      keys,
      visible,
      frozen,
      saved,
      savedFrozen: layoutStorage.loadDataGridColumnFrozenCount(SCOPE),
    });
  }
  storage.clear();

  const allNullRows = ["[]", "[[null, 1], [null, 2]]", "[[1, null, null], [null, null, 2]]", "[[null], [null, null]]", "[[null, null, null]]", '[["", 0, false]]'];
  const allNullCases = allNullRows.map((rows) => {
    const parsed = parseAsTauriReceives(rows);
    const width = Math.max(1, ...parsed.map((row) => row.length), 3);
    const columns = Array.from({ length: width }, (_, i) => `c${i}`);
    const indexes = visibility.allNullColumnIndexes(parsed, columns.map((_, i) => i));
    return { columns, rows, allNull: columns.map((_, i) => indexes.includes(i)) };
  });

  const scopes = [
    { connectionId: "c1", database: "db", schema: "public", context: "query", sql: "  select *\n\tfrom  t  ", columns: ["a", "b"], sourceColumns: ["x", null] },
    { connectionId: "c1", database: "db", context: "table-data", tableSchema: "public", tableName: "orders", sql: "select 1", columns: ["id"] },
    { sql: " select　﻿1  \u0085x ", columns: [] },
    { connectionId: "c2", sql: "", columns: ["", "a\u0000b"], sourceColumns: [] },
    { columns: ["a"], sourceColumns: [null, "extra"] },
  ];
  const layoutScopeKey = scopes.map((scope) => ({
    scope,
    key: layoutStorage.dataGridColumnLayoutScopeKey({ ...scope, sourceColumns: scope.sourceColumns?.map((c) => c ?? undefined) }),
  }));

  const keys2 = ["a\u00000", "b\u00000"];
  const layoutRaws = [
    JSON.stringify({ version: 1, orderKeys: ["b\u00000", "a\u00000", "b\u00000", 3], hiddenKeys: ["a\u00000"] }),
    JSON.stringify({ version: 1, orderKeys: "x", hiddenKeys: ["b\u00000"] }),
    JSON.stringify({ version: 1, orderKeys: [] }),
    JSON.stringify({ version: 1, columnSignature: keys2.join("\u0000"), order: ["b\u00000", "b\u00000"] }),
    JSON.stringify({ version: 1, order: ["b\u00000"] }),
    JSON.stringify({ version: 1, columnSignature: "", order: ["a\u00000"] }),
    JSON.stringify({ version: 1, columnSignature: "a", order: ["b\u00000"] }),
    JSON.stringify({ version: 1, order: "b" }),
    JSON.stringify({ version: 2, orderKeys: [] }),
    JSON.stringify({ version: "1", orderKeys: [] }),
    JSON.stringify({ orderKeys: [] }),
    JSON.stringify([1]),
    JSON.stringify("text"),
    "{not json",
  ];
  const layouts = layoutRaws.map((raw) => {
    storage.setItem(`dbx-data-grid-column-layout:${SCOPE}`, raw);
    return { raw, columnKeys: keys2, layout: quietly(() => layoutStorage.loadDataGridColumnLayout(SCOPE, keys2)) };
  });
  const frozenRaws = ["3", '{"version":1,"frozenCount":2,"orderBeforeFreeze":["a"]}', '{"frozenCount":"2"}', '{"count":2}', "-1", "1.5", "null", '"2"', "{bad"];
  const frozen = frozenRaws.map((raw) => {
    storage.setItem(`dbx-data-grid-frozen-columns:${SCOPE}`, raw);
    return { raw, frozenCount: layoutStorage.loadDataGridColumnFrozenCount(SCOPE) };
  });
  storage.clear();
  layoutStorage.saveDataGridColumnLayout(SCOPE, { orderKeys: ["b", "a", "b"], hiddenKeys: ["a", "a"] });
  const savedLayout = JSON.parse(storage.getItem(`dbx-data-grid-column-layout:${SCOPE}`));
  storage.clear();

  return { columnOrder, allNull: allNullCases, layoutScopeKey, layoutParse: { layouts, frozen, savedLayout } };
}

// ---------------------------------------------------------------- selection, navigation, summary, copy

/** `document` listeners and rAF for useDataGridSelection's drag gestures under Node. */
function installPointerStubs() {
  const listeners = new Map();
  globalThis.document = {
    visibilityState: "visible",
    addEventListener: (type, fn) => {
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type).add(fn);
    },
    removeEventListener: (type, fn) => void listeners.get(type)?.delete(fn),
  };
  globalThis.requestAnimationFrame = () => 1;
  globalThis.cancelAnimationFrame = () => {};
  return { fire: (type, event) => [...(listeners.get(type) ?? [])].forEach((fn) => fn(event)) };
}

const SEL_ROWS = 6;
const SEL_COLS = 4;
const CELL_W = 100;
const ROW_H = 26;
const center = (row, col) => ({ x: col * CELL_W + CELL_W / 2, y: row * ROW_H + ROW_H / 2 });

/** Each script is a list of gestures: cell / drag / up (body), row / rowDrag (gutter), column (header), all (`#`). */
const SELECTION_SCRIPTS = [
  ["click-drag", [{ op: "cell", row: 1, col: 1 }, { op: "drag", row: 3, col: 2 }, { op: "up" }]],
  ["click-shift", [{ op: "cell", row: 2, col: 2 }, { op: "up" }, { op: "cell", row: 0, col: 0, shift: true }, { op: "up" }]],
  ["shift-without-anchor", [{ op: "cell", row: 4, col: 3, shift: true }, { op: "up" }]],
  [
    "cmd-toggle",
    [
      { op: "cell", row: 1, col: 1 },
      { op: "up" },
      { op: "cell", row: 2, col: 1, shift: true },
      { op: "cell", row: 1, col: 1, cmd: true },
      { op: "cell", row: 3, col: 3, cmd: true },
      { op: "cell", row: 3, col: 3, cmd: true },
      { op: "cell", row: 2, col: 1, cmd: true },
    ],
  ],
  ["cmd-consistent-columns", [{ op: "cell", row: 0, col: 2, cmd: true }, { op: "cell", row: 3, col: 2, cmd: true }, { op: "cell", row: 5, col: 2, cmd: true }]],
  [
    "gutter",
    [
      { op: "row", row: 2 },
      { op: "up" },
      { op: "row", row: 4, shift: true },
      { op: "up" },
      { op: "row", row: 3, cmd: true },
      { op: "up" },
      { op: "row", row: 0, cmd: true },
      { op: "up" },
    ],
  ],
  ["gutter-drag", [{ op: "row", row: 1 }, { op: "rowDrag", row: 4 }, { op: "rowDrag", row: 2 }, { op: "up" }, { op: "row", row: 5, shift: true }, { op: "up" }]],
  ["gutter-cmd-drag", [{ op: "row", row: 0 }, { op: "up" }, { op: "row", row: 3, cmd: true }, { op: "rowDrag", row: 5 }, { op: "up" }, { op: "row", row: 4, cmd: true }, { op: "rowDrag", row: 3 }, { op: "up" }]],
  [
    "header",
    [
      { op: "column", col: 1 },
      { op: "column", col: 3, shift: true },
      { op: "column", col: 2, cmd: true },
      { op: "column", col: 0, cmd: true },
      { op: "column", col: 1 },
      { op: "cell", row: 2, col: 2 },
      { op: "up" },
      { op: "column", col: 0, shift: true },
    ],
  ],
  ["all", [{ op: "row", row: 1 }, { op: "up" }, { op: "all" }, { op: "cell", row: 0, col: 0, cmd: true }]],
  ["cell-clears-rows", [{ op: "row", row: 3 }, { op: "up" }, { op: "cell", row: 1, col: 1 }, { op: "up" }, { op: "column", col: 2 }, { op: "row", row: 0 }, { op: "up" }]],
];

async function selectionFixture() {
  const { useDataGridSelection } = await vue("composables/useDataGridSelection.ts");
  const frames = await vue("lib/dataGrid/dataGridSelectionFrames.ts");
  const { ref, computed, effectScope } = await import("vue");
  const pointer = installPointerStubs();
  const columns = computed(() => Array.from({ length: SEL_COLS }, (_, col) => `c${col}`));
  const displayItems = computed(() =>
    Array.from({ length: SEL_ROWS }, (_, id) => ({ id, data: Array.from({ length: SEL_COLS }, (_, col) => id * 10 + col), isNew: false, isDeleted: false, isDirtyCol: [], status: "clean" })),
  );
  const event = ({ x, y }, step = {}, buttons = 1) => ({ button: 0, buttons, clientX: x, clientY: y, shiftKey: !!step.shift, metaKey: !!step.cmd, ctrlKey: false, preventDefault() {} });

  return SELECTION_SCRIPTS.map(([name, script]) => {
    const scope = effectScope();
    const steps = scope.run(() => {
      const sel = useDataGridSelection({
        columns,
        displayItems,
        editingCell: ref(null),
        showTranspose: ref(false),
        transposeRowIndex: ref(null),
        gridRef: ref(undefined),
        cellFromClientPoint: (x, y) => ({ rowIndex: Math.floor(y / ROW_H), colIndex: Math.floor(x / CELL_W) }),
        rowFromClientPoint: (_x, y) => Math.floor(y / ROW_H),
        shouldUpdateDraggedRowsImmediately: () => true,
      });
      let last = { x: 0, y: 0 };
      const snapshot = () => {
        const fr = frames.resolveDataGridSelectionFrames({
          sparseCellCount: sel.selectedCellKeys.value.size,
          hasColumnSelection: sel.hasColumnSelection.value,
          selectedColumnIndexes: sel.selectedColumnIndexes.value,
          selectedRange: sel.selectedRange.value,
          rowCount: SEL_ROWS,
        }).frames;
        const outer = frames.dataGridSelectionUsesOuterFrame(fr);
        const suppress = fr.length > 0 && fr.every(frames.dataGridFrameIsMultiCell);
        const cells = [];
        for (let row = 0; row < SEL_ROWS; row++) {
          for (let col = 0; col < SEL_COLS; col++) {
            if (!sel.cellIsSelected(row, col)) continue;
            // canvasDataGridRenderer.ts:512 `selectedBorderVisual`, else the outer-frame edges.
            const single = suppress ? false : outer ? frames.dataGridSelectionFrameKindAtCell(fr, row, col) !== "range" : true;
            cells.push([row, col, single ? "single" : frames.dataGridSelectionEdgeMask(fr, row, col)]);
          }
        }
        const covered = [];
        for (let row = 0; row < SEL_ROWS; row++) if (!sel.isRowSelected(row) && fr.length > 0 && frames.dataGridFrameCoversRow(fr, row)) covered.push(row);
        return {
          anchor: sel.selectionAnchor.value,
          focus: sel.selectionFocus.value,
          rows: [...sel.selectedRowIds.value].sort((a, b) => a - b),
          columns: [...sel.selectedColumnIndexes.value].sort((a, b) => a - b),
          cells,
          covered,
          count: sel.selectedCellCount.value,
          selectingAll: sel.isSelectingAll.value,
          dragging: sel.isSelectingCells.value,
          lastClickedRow: sel.lastClickedRowIndex.value,
        };
      };
      const out = script.map((step) => {
        if (step.op === "cell") {
          last = center(step.row, step.col);
          sel.handleDataCellMousedown(step.row, step.col, step.row, event(last, step));
        } else if (step.op === "drag" || step.op === "rowDrag") {
          last = center(step.row, step.col ?? 0);
          pointer.fire("mousemove", event(last));
        } else if (step.op === "up") {
          pointer.fire("mouseup", event(last, {}, 0));
        } else if (step.op === "row") {
          last = center(step.row, 0);
          sel.beginRowSelection(step.row, step.row, event(last, step));
        } else if (step.op === "column") {
          sel.selectColumn(step.col, event({ x: 0, y: 0 }, step));
        } else if (step.op === "all") {
          sel.selectAllCells();
        } else throw new Error(`unknown op ${step.op}`);
        return { ...step, state: snapshot() };
      });
      sel.finishCellSelection();
      sel.finishRowSelection();
      return out;
    });
    scope.stop();
    return { name, rows: SEL_ROWS, cols: SEL_COLS, steps };
  });
}

async function navigationFixture() {
  const nav = await vue("lib/dataGrid/dataGridNavigation.ts");
  const bounds = [
    { rowCount: 100, visibleColumnCount: 5, pageRowCount: 20 },
    { rowCount: 3, visibleColumnCount: 1, pageRowCount: 0 },
    { rowCount: 0, visibleColumnCount: 4, pageRowCount: 10 },
  ];
  const positions = [
    { rowIndex: 0, colIndex: 0 },
    { rowIndex: 2, colIndex: 0 },
    { rowIndex: 50, colIndex: 3 },
    { rowIndex: 99, colIndex: 4 },
  ];
  const directions = ["up", "down", "left", "right", "home", "end", "pageUp", "pageDown", "docHome", "docEnd"];
  const cells = [];
  for (const b of bounds) for (const position of positions) for (const direction of directions) cells.push({ bounds: b, position, direction, next: nav.navigateDataGridCell(position, direction, b) });
  const rowScrollTop = [];
  for (const alignment of ["nearest", "start", "end"]) {
    for (const [rowIndex, currentScrollTop] of [[0, 0], [3, 200], [30, 0], [30, 600], [10, 130]]) {
      rowScrollTop.push({ rowIndex, rowHeight: 26, viewportHeight: 260, currentScrollTop, alignment, top: nav.dataGridRowScrollTop({ rowIndex, rowHeight: 26, viewportHeight: 260, currentScrollTop, alignment }) });
    }
  }
  const pageScrollTop = [[0, 20, 0, 1000], [20, 40, 300, 1000], [40, 20, 500, 1000], [90, 99, 900, 950], [5, 0, 40, 1000]].map(([previousRowIndex, rowIndex, currentScrollTop, maximumScrollTop]) => ({
    previousRowIndex,
    rowIndex,
    rowHeight: 26,
    currentScrollTop,
    maximumScrollTop,
    top: nav.dataGridPageScrollTop({ previousRowIndex, rowIndex, rowHeight: 26, currentScrollTop, maximumScrollTop }),
  }));
  return { cells, rowScrollTop, pageScrollTop };
}

const LOCALES = ["az", "en", "es", "it", "ja", "ko", "pt-BR", "tr", "zh-CN", "zh-TW"];
/** Cell lists as dbx-core holds them (JSON text), summarized as Vue receives them. */
const SUMMARY_CASES = [
  ["mixed", '[[1, "12", ""], [null, true, "abc"], [2.5, " 3 ", "x"]]'],
  ["integers", "[[1, 2], [3, 4]]"],
  ["decimal", "[[1234.5]]"],
  ["fractions", "[[0.1, 0.2]]"],
  ["big integer string", '[["9007199254740993", 1]]'],
  ["big integer", "[[9007199254740993, 1]]"],
  ["negative", '[[-1234.5, "-0.25"]]'],
  ["no numbers", '[[null, "a", true]]'],
  ["hex and exponent", '[["0x10", "1e3", " 7\\n"]]'],
  ["infinity", '[["Infinity", 1]]'],
];
const FORMAT_VALUES = [0, -0, 18, 123456789, 1234.5, 12345.25, -1234.5, 0.30000000000000004, 1.0000000000005, 1e-7, 1234567.891, 2.5, 1e21, 9007199254740992];

async function summaryFixture() {
  const gs = await vue("lib/dataGrid/gridSelection.ts");
  const cases = SUMMARY_CASES.map(([name, json]) => {
    const rows = parseAsTauriReceives(json);
    const summary = gs.summarizeSelection({ columns: rows[0].map((_, i) => `c${i}`), rows });
    return { name, json, summary, sum: gs.formatSelectionAggregate(summary.sum, "en"), average: gs.formatSelectionAverage(summary.average, "en") };
  });
  const format = FORMAT_VALUES.map((value) => ({
    value: Object.is(value, -0) ? "-0" : value,
    aggregate: Object.fromEntries(LOCALES.map((locale) => [locale, gs.formatSelectionAggregate(value, locale)])),
  }));
  const average = [null, undefined, Number.NaN, 2.5].map((value) => ({ value: value === undefined ? "undefined" : Number.isNaN(value) ? "NaN" : value, text: gs.formatSelectionAverage(value, "en") }));
  return { cases, format, average };
}

async function copyPreferenceFixture() {
  const { resolveDataGridCopyPreference, DATA_GRID_DEFAULT_COPY_PREFERENCES } = await vue("lib/dataGrid/dataGridCopyExtractor.ts");
  return DATA_GRID_DEFAULT_COPY_PREFERENCES.flatMap((preference) => [0, 1, 2, 6].map((cells) => ({ preference, cells, extractor: resolveDataGridCopyPreference(preference, cells) })));
}

const COPY_COLUMNS = ["id", "name", "amount", "big", "doc", "bin"];
const COPY_TYPES = ["integer", "text", "numeric", "bigint", "json", "varbinary(16)"];
const COPY_ROWS = '[[1, "Alice", 1.5, 9007199254740993, "{\\"a\\": 1.50, \\"n\\": 9007199254740993}", "0x616263"], [2, "Bob\\tTab", null, 42, null, "0xff00"], [3, "Carol \\"C\\"", 2.25, -9007199254740993, "[1, 2]", null]]';
const COPY_SELECTIONS = [
  ["one cell", [0, 1, 2, 3, 4, 5], [{ op: "cell", row: 1, col: 1 }, { op: "up" }]],
  ["2x3 range", [0, 1, 2, 3, 4, 5], [{ op: "cell", row: 0, col: 2 }, { op: "up" }, { op: "cell", row: 1, col: 4, shift: true }]],
  ["two full rows", [0, 1, 2, 3, 4, 5], [{ op: "row", row: 0 }, { op: "up" }, { op: "row", row: 2, cmd: true }, { op: "up" }]],
  ["hidden column rows", [0, 2, 3, 5], [{ op: "row", row: 1 }, { op: "up" }]],
  ["column", [0, 1, 2, 3, 4, 5], [{ op: "column", col: 3 }]],
  ["inconsistent cells", [0, 1, 2, 3, 4, 5], [{ op: "cell", row: 0, col: 0, cmd: true }, { op: "cell", row: 1, col: 1, cmd: true }]],
];
const COPY_EXTRACTORS = ["raw", "tsv", "tsv-with-headers", "csv", "csv-with-headers", "pipe-separated", "one-row", "json", "json-lines", "sql-in-list", "sql-inserts", "sql-updates", "sql-select", "where-clause", "markdown", "html", "xml", "pretty"];

async function copyFixture() {
  const { useDataGridSelection } = await vue("composables/useDataGridSelection.ts");
  const { useDataGridExtractor } = await vue("composables/useDataGridExtractor.ts");
  const { DEFAULT_DATA_GRID_EXTRACTOR_OPTIONS } = await vue("lib/dataGrid/dataGridCopyExtractor.ts");
  const { ref, computed } = await import("vue");
  const { createI18n } = await import("vue-i18n");
  const { default: en } = await vue("i18n/locales/en.ts");
  const i18n = createI18n({ legacy: false, locale: "en", fallbackLocale: "en", missingWarn: false, fallbackWarn: false, messages: { en } });
  const pointer = installPointerStubs();
  const fullRows = parseAsTauriReceives(COPY_ROWS);
  let sent = [];
  let toasts = [];
  globalThis.__parity.handlers["lib/backend/api.ts"] = {
    extractDataGridSelection: async (request) => {
      sent.push(JSON.parse(JSON.stringify(request)));
      return { text: "", mimeType: "text/plain", fileExtension: "txt", rowCount: 0, columnCount: 0 };
    },
  };
  globalThis.__parity.handlers["composables/useToast.ts"] = { useToast: () => ({ toast: (message, duration) => toasts.push([message, duration ?? null]), dismissToast() {} }) };

  const cases = [];
  for (const [name, visible, script] of COPY_SELECTIONS) {
    const { sel, extractor } = await runInSetup(() => {
      const visibleColumnIndexes = computed(() => visible);
      const columns = computed(() => visible.map((i) => COPY_COLUMNS[i]));
      const allDisplayItems = computed(() => fullRows.map((data, id) => ({ id, data, isNew: false, isDeleted: false, isDirtyCol: [], status: "clean" })));
      const displayItems = computed(() => allDisplayItems.value.map((item) => ({ ...item, data: visible.map((i) => item.data[i] ?? null) })));
      const sel = useDataGridSelection({ columns, displayItems, editingCell: ref(null), showTranspose: ref(false), transposeRowIndex: ref(null), gridRef: ref(undefined) });
      const extractor = useDataGridExtractor({
        columns,
        displayItems,
        allColumns: computed(() => COPY_COLUMNS),
        allDisplayItems,
        allSourceColumns: computed(() => undefined),
        visibleColumnIndexes,
        columnTypes: computed(() => visible.map((i) => COPY_TYPES[i])),
        extractorOptions: computed(() => DEFAULT_DATA_GRID_EXTRACTOR_OPTIONS),
        databaseType: computed(() => "mysql"),
        identifierQuote: computed(() => undefined),
        tableMeta: computed(() => undefined),
        hasCellSelection: sel.hasCellSelection,
        selectedCells: sel.selectedCells,
        selectedCellMatrix: sel.selectedCellMatrix,
        hasRowSelection: sel.hasRowSelection,
        hasColumnSelection: sel.hasColumnSelection,
        selectedRowIds: sel.selectedRowIds,
        contextCell: ref(null),
        contextSelectionIsSynthetic: ref(false),
        copyText: async () => true,
        // `canCopySqlInsert` without table metadata: rows and a selected column (useDataGridExport.ts:731-734).
        canCopySqlInsert: (request) => request.rows.length > 0 && request.selectedColumnIndexes.length > 0,
        buildMongoInsert: async () => undefined,
      });
      return { sel, extractor };
    }, [i18n]);
    let last = { x: 0, y: 0 };
    const event = ({ x, y }, step = {}, buttons = 1) => ({ button: 0, buttons, clientX: x, clientY: y, shiftKey: !!step.shift, metaKey: !!step.cmd, ctrlKey: false, preventDefault() {} });
    for (const step of script) {
      if (step.op === "cell") {
        last = center(step.row, step.col);
        sel.handleDataCellMousedown(step.row, step.col, step.row, event(last, step));
      } else if (step.op === "up") pointer.fire("mouseup", event(last, {}, 0));
      else if (step.op === "row") {
        last = center(step.row, 0);
        sel.beginRowSelection(step.row, step.row, event(last, step));
      } else if (step.op === "column") sel.selectColumn(step.col, event({ x: 0, y: 0 }, step));
      else throw new Error(`unknown op ${step.op}`);
    }
    const run = async (fn) => {
      sent = [];
      toasts = [];
      await fn();
      if (sent.length > 1) throw new Error(`${name}: more than one extractor request`);
      return { request: sent[0] ?? null, toasts };
    };
    const extractors = [];
    for (const id of COPY_EXTRACTORS) extractors.push({ extractor: id, ...(await run(() => extractor.copyWithExtractor(id))) });
    const smart = await run(() => extractor.copyWithPreference("smart"));
    sel.finishCellSelection();
    sel.finishRowSelection();
    cases.push({ name, visible, script, extractors, smart });
  }
  return { columns: COPY_COLUMNS, columnTypes: COPY_TYPES, rows: COPY_ROWS, dbType: "mysql", options: DEFAULT_DATA_GRID_EXTRACTOR_OPTIONS, cases };
}

/**
 * dataGridToolbar.ts (`dataGridToolbarCompactBreakpoint`, `isDataGridToolbarCompact`,
 * `dataGridToolbarActionCollapseCount`, `dataGridToolbarIntervalOptions`) and
 * dataGridColumnLookup.ts (`buildDataGridColumnLookupItems`, `filterDataGridColumnLookupItems`):
 * the rules behind the grid toolbar row and the Columns / Go to column popovers.
 */
async function toolbarFixture() {
  const toolbar = await vue("lib/dataGrid/dataGridToolbar.ts");
  const lookup = await vue("lib/dataGrid/dataGridColumnLookup.ts");
  const widths = [0, 1, 300, 600, 749, 800, 899, 900, 950, 1000, 1049, 1050, 1051, 1200, 2000];
  const viewports = [0, 600, 800, 1000, 1200, 1400, 1500, 2000, 4000];
  const toolbarCompact = [];
  const collapseCount = [];
  for (const minimumWidth of [undefined, 1050]) {
    for (const viewportWidth of viewports) {
      for (const toolbarWidth of widths) {
        const extra = minimumWidth === undefined ? {} : { minimumWidth };
        toolbarCompact.push({
          toolbarWidth,
          viewportWidth,
          ...extra,
          breakpoint: toolbar.dataGridToolbarCompactBreakpoint(viewportWidth, minimumWidth),
          compact: toolbar.isDataGridToolbarCompact(toolbarWidth, viewportWidth, minimumWidth),
        });
        collapseCount.push({ toolbarWidth, viewportWidth, ...extra, count: toolbar.dataGridToolbarActionCollapseCount(toolbarWidth, viewportWidth, minimumWidth) });
      }
    }
  }
  const intervalOptions = [];
  for (const options of [[5, 10, 30, 60, 300], [], [10, 10, 5]]) {
    for (const current of [1, 5, 7, 10, 45, 300, 301, 600, 0, -5]) {
      intervalOptions.push({ options, current, result: toolbar.dataGridToolbarIntervalOptions(options, current) });
    }
  }
  const sets = [
    { columns: ["id", "user_name", "userProfile", "created_at", "order_id", "OrderTotal", "x"], columnComments: [undefined, "Login name", "Profile blob", "", "Order key", undefined, "tiny"] },
    { columns: ["a", "b", "c"], sourceColumns: ["users.a", undefined, "t.c"], columnComments: ["first", undefined, "third"] },
    { columns: ["customer_first_name", "customerLastName", "CUSTOMER_EMAIL", "customer-phone", "id2", "id10"] },
  ];
  const queries = ["", " ", "id", "ID", "up", "u", "up ", "name", "cfn", "clm", "log", "key", "zz", "ord", "ot", "_at", "ca", "first", "users", "t.c", "customer", "c e", "e1", "10", "2", "xx", "cu_n"];
  const columnFilter = [];
  for (const options of sets) {
    const items = lookup.buildDataGridColumnLookupItems(options);
    for (const query of queries) {
      columnFilter.push({ items, query, result: lookup.filterDataGridColumnLookupItems(items, query).map((item) => item.index) });
    }
  }
  return { toolbarCompact, collapseCount, intervalOptions, columnFilter };
}

/** Each Vue menu item as the Rust `menus::describe` writes it: `"sep"`, else `key|Icon|enabled|selected`. */
function describeMenu(items) {
  const out = [];
  for (const item of items) {
    if (item.separator) {
      out.push("sep");
      continue;
    }
    if (item.separatorBefore) out.push("sep");
    out.push(`${item.label}|${item.icon ?? "-"}|${!item.disabled}|${!!item.checked}`);
  }
  return out;
}

/** DataGrid.vue `shortTypeName` (DG:796-808; not exported from the SFC). The GaussDB-M branch needs a driver profile. */
function shortTypeName(t) {
  const names = {
    "character varying": "varchar",
    character: "char",
    "double precision": "double",
    "timestamp without time zone": "timestamp",
    "timestamp with time zone": "timestamptz",
    "time without time zone": "time",
    "time with time zone": "timetz",
    boolean: "bool",
    integer: "int",
    smallint: "int2",
    real: "float4",
  };
  return names[t.toLowerCase()] ?? t;
}

/**
 * Task 5, the column header:
 * - sortMenu / compactMenu / headerMenu: lib/dataGrid/dataGridContextMenu.ts
 *   `createDataGridSortMenuItems`, `createDataGridCompactColumnActionItems`,
 *   `createDataGridColumnContextMenuItems` (labels are the i18n keys, icons the Lucide names).
 * - localSort: lib/dataGrid/dataGridSort.ts `sortDataGridRowIndexes`, `compareDataGridValues`,
 *   `nextDataGridSortState` over cells as the webview receives them (`parseAsTauriReceives`).
 * - headerType: DataGrid.vue `headerColumnType` (DG:778-790): `resolveHeaderColumnType`,
 *   `compactHeaderColumnType`, `shortTypeName`.
 */
/** A `computed(() => ...)` of DataGrid.vue, read from the source, as a function of its free names. */
function dataGridComputed(name, params) {
  const text = readFileSync(join(src, "components/grid/DataGrid.vue"), "utf8");
  const head = `const ${name} = computed(() =>`;
  const start = text.indexOf(head);
  if (start < 0) throw new Error(`DataGrid.vue has no ${name}`);
  const rest = text.slice(start + head.length);
  const block = rest.trimStart().startsWith("{");
  const body = block ? rest.slice(rest.indexOf("{") + 1, rest.indexOf("\n});\n")) : `return (${rest.slice(0, rest.indexOf(");\n"))});`;
  return new Function(...params, body);
}

// Task 8: the grid footer. lib/dataGrid/dataGridPagination.ts and paginationPageSize.ts are run as
// they are; `canJumpLastPage` and `exportMenuItems` are DataGrid.vue's computed bodies read from the
// source; `totalLabel` is the footer's v-if chain (DG:13320-13343) over the computed refs of
// DG:2973-3067, built from the real helpers.
async function footerFixture() {
  const pg = await vue("lib/dataGrid/dataGridPagination.ts");
  const ps = await vue("lib/dataGrid/paginationPageSize.ts");

  const totalLabel = [];
  const rowCount = 100;
  for (const manual of [undefined, 0, 250])
    for (const prop of [undefined, 40, 500])
      for (const propExact of [true, false])
        for (const estimated of [false, true])
          for (const propLoading of [false, true])
            for (const manualLoading of [false, true])
              for (const canCount of [false, true])
                for (const affected of [0, 900]) {
                  const serverKnown = typeof manual === "number" ? manual : prop;
                  const inferred = affected > rowCount ? affected : undefined;
                  const displayed = serverKnown ?? inferred;
                  const isExact = typeof manual === "number" || propExact !== false;
                  const labelKey = pg.dataGridTotalRowCountLabelKey(isExact, estimated ? "estimated" : "at-least");
                  const busy = propLoading || manualLoading;
                  const rerun = pg.showDataGridRerunTotalCountAction({ canCalculateTotalRowCount: canCount, displayedTotalRowCount: displayed, totalRowCountIsExact: isExact });
                  const exactAction = canCount && (isExact === false || typeof displayed !== "number");
                  const suffixes = [];
                  if (rerun && !(busy && !manualLoading)) suffixes.push({ key: "grid.totalRowCountWithAction", count: displayed, loading: manualLoading });
                  else if (typeof displayed === "number" && displayed >= 0) suffixes.push({ key: labelKey, count: displayed });
                  if (busy && !(rerun && manualLoading)) suffixes.push({ key: "grid.totalRowCountLoading" });
                  else if (exactAction) suffixes.push({ key: "grid.calculateTotalRowsInline" });
                  totalLabel.push({ manual: manual ?? null, prop: prop ?? null, propExact, estimated, propLoading, manualLoading, canCount, affected, rowCount, suffixes });
                }

  const rerunAction = [];
  for (const canCalculateTotalRowCount of [false, true])
    for (const displayedTotalRowCount of [undefined, -1, 0, 7])
      for (const totalRowCountIsExact of [false, true])
        rerunAction.push({ canCount: canCalculateTotalRowCount, displayed: displayedTotalRowCount ?? null, exact: totalRowCountIsExact, show: pg.showDataGridRerunTotalCountAction({ canCalculateTotalRowCount, displayedTotalRowCount, totalRowCountIsExact }) });

  const canJumpLastPage = dataGridComputed("canJumpLastPage", ["canGoNextPage", "hasKnownPaginationTotalRowCount", "allRowsLoaded", "props"]);
  const canGoNext = [];
  const canJumpLast = [];
  for (const hasMore of [false, true])
    for (const rowCount of [0, 40, 100, 250])
      for (const pageSize of [1, 100])
        for (const pageOffset of [undefined, 0, 100, 200])
          for (const currentPage of [1, 3])
            for (const totalRowCount of [undefined, 0, 250])
              for (const allRowsLoaded of [false, true]) {
                const options = { hasMore, rowCount, pageSize, pageOffset, currentPage, totalRowCount, allRowsLoaded };
                const next = pg.canGoNextDataGridPage(options);
                const plain = { ...options, pageOffset: pageOffset ?? null, totalRowCount: totalRowCount ?? null };
                canGoNext.push({ ...plain, next });
                for (const canCount of [false, true]) {
                  const last = canJumpLastPage(
                    { value: next },
                    { value: typeof totalRowCount === "number" },
                    { value: allRowsLoaded },
                    { tableMeta: undefined, countSql: canCount ? "select count(*) from t" : undefined, countTotalRows: undefined },
                  );
                  canJumpLast.push({ ...plain, canCount, last: !!last });
                }
              }

  const pageSizeOptions = [0, 1, 50, 99, 100, 200, 1000, 5000, 1000000, 2000000].map((current) => ({ current, options: ps.resultPageSizeMenuOptions(current) }));
  const normalizePageSize = [];
  for (const value of ["200", " 250.9 ", "", "abc", "0", "-5", "5000000", "1e3", "0x10", "Infinity", "12px", "7", 300, 0.5, null, true])
    for (const fallback of [100, 50, 0, 2000000]) normalizePageSize.push({ value, fallback, result: ps.normalizeResultPageSize(value, fallback) });

  const exportMenuItems = dataGridComputed("exportMenuItems", ["props", "isMultiRow", "t"]);
  const exportItems = [];
  for (const fullResultExport of [false, true])
    for (const sql of ["select 1", "  ", undefined])
      for (const allResults of [1, 2])
        for (const multiRow of [false, true]) {
          const props = {
            context: "results",
            sql,
            exportSql: undefined,
            fullExportResult: fullResultExport ? () => undefined : undefined,
            allExportResults: Array.from({ length: allResults }, () => ({})),
          };
          const items = exportMenuItems(props, { value: multiRow }, (key) => key).map((item) => ({ key: item.label, separatorBefore: !!item.separatorBefore }));
          exportItems.push({ fullResultExport, sql: sql ?? null, allResults, multiRow, items });
        }

  return { totalLabel, rerunAction, canGoNext, canJumpLast, pageSizeOptions, normalizePageSize, exportItems };
}

async function headerFixture() {
  const cm = await vue("lib/dataGrid/dataGridContextMenu.ts");
  const sort = await vue("lib/dataGrid/dataGridSort.ts");
  const ct = await vue("lib/dataGrid/dataGridColumnType.ts");

  const sortLabels = {
    databaseAscending: "grid.sortDatabaseAscending",
    databaseDescending: "grid.sortDatabaseDescending",
    currentPageAscending: "grid.sortCurrentPageAscending",
    currentPageDescending: "grid.sortCurrentPageDescending",
    clear: "grid.clearSort",
  };
  const sortIcons = { database: "Database", ascending: "ArrowUp", descending: "ArrowDown", clear: "Eraser" };
  const states = [
    { column: null, columnIndex: null, direction: "asc", mode: "database" },
    { column: "b", columnIndex: 1, direction: "asc", mode: "local" },
    { column: "b", columnIndex: 1, direction: "desc", mode: "local" },
    { column: "b", columnIndex: 1, direction: "desc", mode: "database" },
    { column: "a", columnIndex: 0, direction: "asc", mode: "local" },
  ];
  const sortMenu = [];
  for (const state of states) {
    for (const databaseSortEnabled of [true, false]) {
      const items = cm.createDataGridSortMenuItems({ column: "b", columnIndex: 1, state, labels: sortLabels, icons: sortIcons, databaseSortEnabled });
      sortMenu.push({ state, col: 1, databaseSortEnabled, rows: describeMenu(items) });
    }
  }

  const compactMenu = [];
  for (const formatterAvailable of [false, true]) {
    for (const formatterActive of [false, true]) {
      for (const serverFilterAvailable of [false, true]) {
        const items = cm.createDataGridCompactColumnActionItems({
          labels: { formatter: "grid.columnFormatter", clearFormatter: "grid.clearFormatter", localFilter: "grid.localFilter", serverFilter: "grid.databaseValueFilter" },
          icons: { formatter: "CodeXml", clearFormatter: "Eraser", filter: "Funnel", database: "Database" },
          formatterAvailable,
          formatterActive,
          serverFilterAvailable,
        });
        compactMenu.push({ formatterAvailable, formatterActive, serverFilterAvailable, rows: describeMenu(items) });
      }
    }
  }

  const headerLabels = {
    copyName: "grid.copyColumnName",
    copyNames: "grid.copyColumnNames",
    details: "grid.openColumnDetailsDialog",
    copyAlterSql: "grid.copyAlterColumnSql",
    databaseAscending: "grid.sortDatabaseAscending",
    databaseDescending: "grid.sortDatabaseDescending",
    localAscending: "grid.sortCurrentPageAscending",
    localDescending: "grid.sortCurrentPageDescending",
    clearSort: "grid.clearSort",
    freezeToColumn: "grid.freezeToColumn",
    freezeSelectedColumns: "grid.freezeSelectedColumns",
    unfreezeColumns: "grid.unfreezeColumns",
  };
  const headerIcons = { copy: "Copy", columnDetails: "TableProperties", database: "Database", ascending: "ArrowUp", descending: "ArrowDown", clearSort: "Eraser" };
  const noop = () => {};
  const actions = { copyName: noop, copyNames: noop, details: noop, copyAlterSql: noop, sort: noop, freezeToColumn: noop, freezeSelectedColumns: noop, unfreezeColumns: noop };
  const headerMenu = [];
  for (const [headerColumn, contextColumn] of [[true, false], [false, true], [true, true], [false, false]]) {
    for (const hasSort of [false, true]) {
      for (const databaseSortEnabled of [true, false]) {
        for (const frozenColumnCount of [0, 2]) {
          for (const hasColumnSelection of [false, true]) {
            for (const contextVisibleColIdx of [undefined, 1]) {
              for (const canCopyAlterSql of [false, true]) {
                const options = { headerColumn, contextColumn, canCopyAlterSql, canFilter: canCopyAlterSql, hasSort, sortMode: "local", databaseSortEnabled, frozenColumnCount, contextVisibleColIdx, hasColumnSelection };
                const items = cm.createDataGridColumnContextMenuItems({
                  ...options,
                  labels: headerLabels,
                  icons: headerIcons,
                  actions,
                  filterSubmenu: { label: "grid.filter", icon: "Funnel", children: [] },
                });
                headerMenu.push({ ...options, contextVisibleColIdx: contextVisibleColIdx ?? null, rows: describeMenu(items) });
              }
            }
          }
        }
      }
    }
  }

  const SORT_CASES = [
    ["numeric strings", "numeric", '["10", null, 2, "-3.5", 9007199254740993, 1000.0, "1e3", "0.050", "abc", "+7"]'],
    ["integers with nulls", "integer", "[3, null, 1, 2, null, -1, 0]"],
    ["text natural", "text", '["item10", "Item2", "item1", null, "_x", "a-b", "ab", "a b", "éclair", "Eclair", "zeta", "002", "2"]'],
    ["text punctuation", "varchar", '["$5", "#tag", "@me", "~x", "(p)", "[b]", "a.b", "a,b", "Z", "z", "0", " lead"]'],
    ["timestamps", "timestamptz", '["2024-01-02 00:00:00+02", "2024-01-01 23:30:00", "infinity", "-infinity", "2023-12-31", "2024-01-01T23:30:00.5Z", null, "2024-01-01 23:30:00.25-01:30"]'],
    ["booleans", "boolean", "[true, false, null, true]"],
    ["mixed untyped", "", '[1, "1", true, null, 2.5, "b", [1, 2], {"a": 1}]'],
  ];
  const localSort = [];
  for (const [name, columnType, json] of SORT_CASES) {
    const values = parseAsTauriReceives(json);
    const rows = values.map((value) => [value]);
    for (const direction of ["asc", "desc"]) {
      localSort.push({ name, columnType, json, direction, indexes: sort.sortDataGridRowIndexes(rows, 0, direction, columnType || undefined) });
    }
  }
  const nextSort = [];
  let state = { column: null, columnIndex: null, direction: "asc" };
  for (const [column, columnIndex] of [["a", 0], ["a", 0], ["a", 0], ["b", 1], ["a", 0]]) {
    state = sort.nextDataGridSortState(state, column, columnIndex);
    nextSort.push({ column: columnIndex, result: state.column === null ? null : { column: state.columnIndex, direction: state.direction } });
  }

  const HEADER_TYPES = [
    [undefined, "character varying"],
    ["", " Character Varying "],
    ["varchar(255)", "text"],
    [undefined, "enum('a','b')"],
    [undefined, "ENUM ( 'x' )"],
    [undefined, "timestamp without time zone"],
    [undefined, "INTEGER"],
    ["  ", "int4"],
    [undefined, "  "],
    [undefined, undefined],
    ["numeric(10,2)", undefined],
    [undefined, "Nullable(Int64)"],
  ];
  const headerType = HEADER_TYPES.map(([meta, result]) => {
    const resolved = ct.resolveHeaderColumnType({ tableColumnType: meta, resultColumnTypes: [result], actualColIdx: 0 });
    return { meta: meta ?? null, result: result ?? null, text: resolved ? shortTypeName(ct.compactHeaderColumnType(resolved)) : "" };
  });

  return { sortMenu, compactMenu, headerMenu, localSort: { cases: localSort, next: nextSort }, headerType };
}

export async function buildFixture() {
  const { resolveDataGridTypeVisualKind, isNumericColumnType } = await vue("lib/dataGrid/dataGridColumnType.ts");
  const { resolveDataGridCellTextRole } = await vue("lib/dataGrid/dataGridCellTextVisual.ts");
  const { DATA_GRID_TYPE_COLOR_KEYS, DEFAULT_DATA_GRID_TYPE_COLORS_LIGHT, DEFAULT_DATA_GRID_TYPE_COLORS_DARK } = await vue("lib/dataGrid/dataGridTypeColorScheme.ts");
  const { resolveDataGridPaintTheme } = await vue("lib/dataGrid/dataGridPaintTheme.ts");
  const { displayCellValue, firstLineCellDisplayValue, limitDataGridCellDisplay } = await vue("lib/dataGrid/cellValue.ts");
  const { binaryCellDisplayText } = await vue("lib/dataGrid/binaryCellDownload.ts");

  const typeInputs = [...columnTypeSetNames(), ...EXTRA_TYPES];
  const typeKind = [
    { type: null, kind: resolveDataGridTypeVisualKind(undefined) },
    ...typeInputs.map((type) => ({ type, kind: resolveDataGridTypeVisualKind(type) })),
    ...DB_TYPES.map(([type, dbType]) => ({ type, ...(dbType ? { dbType } : {}), kind: resolveDataGridTypeVisualKind(type, dbType) })),
  ];
  const isNumeric = [{ type: null, numeric: isNumericColumnType(undefined) }, ...typeInputs.map((type) => ({ type, numeric: isNumericColumnType(type) }))];

  const textRole = [];
  for (let bits = 0; bits < 128; bits++) {
    const state = {
      colorize: !!(bits & 1),
      kind: bits & 2 ? "unknown" : "integer",
      isNull: !!(bits & 4),
      isControl: !!(bits & 8),
      isSelected: !!(bits & 16),
      isSearchMatch: !!(bits & 32),
      isCurrentSearchMatch: !!(bits & 64),
    };
    const role = resolveDataGridCellTextRole({
      colorizeTypes: state.colorize,
      typeKind: state.kind,
      isNull: state.isNull,
      isControl: state.isControl,
      isSelected: state.isSelected,
      isSearchMatch: state.isSearchMatch,
      isCurrentSearchMatch: state.isCurrentSearchMatch,
    });
    textRole.push({ ...state, role });
  }

  const paintFor = (isDark) => {
    const pt = resolveDataGridPaintTheme({ getVar: gridRootVars(isDark), isDark });
    return {
      ...headerPaint(isDark),
      striped_row: pt.rowMuted,
      active_row: pt.cellActive,
      cell_hover: pt.cellHover,
      cell_selected: pt.cellSelected,
      cell_selected_single: pt.cellSelectedSingle,
      cell_selected_border: pt.cellSelectedBorder,
      row_number: pt.rowNumberDefault,
      row_number_active: pt.rowNumberActive,
      row_number_selected: pt.rowNumberSelected,
      crosshair_row: pt.cellCrosshairRow,
      crosshair_col: pt.cellCrosshairCol,
      search: pt.cellSearch,
      current_search: pt.cellCurrentSearch,
      current_search_border: pt.cellCurrentSearchBorder,
    };
  };

  const cellText = CELL_TEXT_CASES.map(([name, json, columnType]) => {
    const value = parseAsTauriReceives(json);
    const display = binaryCellDisplayText(value, columnType, undefined, undefined) ?? limitDataGridCellDisplay(displayCellValue(value));
    return { name, json, ...(columnType ? { columnType } : {}), text: firstLineCellDisplayValue(display, false) };
  });

  const storage = installLocalStorage();
  const { widths, rowNumberWidth, maxRowNumber } = await widthFixture();
  const { columnOrder, allNull, layoutScopeKey, layoutParse } = await columnLayoutFixture(storage);
  // Before the pointer stubs: the paint theme reads `document` when it exists.
  const paint = { light: paintFor(false), dark: paintFor(true) };
  const selection = await selectionFixture();
  const navigation = await navigationFixture();
  const summary = await summaryFixture();
  const copyPreference = await copyPreferenceFixture();
  const copy = await copyFixture();
  delete globalThis.document;
  delete globalThis.requestAnimationFrame;
  delete globalThis.cancelAnimationFrame;
  const toolbar = await toolbarFixture();
  // Task 5; after the pointer stubs are removed.
  const header = await headerFixture();
  // Task 8; outside the pointer stubs too.
  const footer = await footerFixture();

  return sortKeys({
    selection,
    navigation,
    summary,
    copyPreference,
    copy,
    ...toolbar,
    ...header,
    ...footer,
    generatedBy: "scripts/gpui/grid-parity.mjs",
    widths,
    rowNumberWidth,
    maxRowNumber,
    layoutScopeKey,
    layoutParse,
    allNull,
    columnOrder,
    typeKind,
    isNumeric,
    textRole,
    typeColors: {
      light: DEFAULT_DATA_GRID_TYPE_COLORS_LIGHT,
      dark: DEFAULT_DATA_GRID_TYPE_COLORS_DARK,
      darkTooltip: darkTooltipColors(DATA_GRID_TYPE_COLOR_KEYS),
    },
    paint,
    cellText,
  });
}

const isMain = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const text = JSON.stringify(await buildFixture(), null, 2) + "\n";
  if (process.argv.includes("--check")) {
    const current = readCurrent(OUTPUT);
    if (current !== text) {
      console.error("grid-parity.json is stale or missing.");
      console.error("Regenerate: TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/grid-parity.mjs");
      process.exit(1);
    }
    console.log("grid-parity.json is up to date");
  } else {
    writeFileSync(OUTPUT, text);
    console.log(`wrote ${OUTPUT}`);
  }
}
