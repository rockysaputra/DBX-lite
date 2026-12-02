// Runs Vue `*.spec.ts` files under Node and records every call a spec body makes into the
// modules under test, as `{test, fn, args, result}` cases (shared by shortcut-parity.mjs,
// sql-params-parity.mjs and settings-parity.mjs). This is how "port every case of the Vue spec"
// stays mechanical: the spec inputs are the Vue authors' own, and the outputs come from the real
// module, not from the spec's expectations.
//
// - The recorded modules are replaced through parity-harness.mjs `stubModules` (`keep: true`):
//   each exported function becomes a recorder that calls the real function. Only top-level calls
//   are recorded (a recorded function that calls another recorded module is one case).
// - `vitest` resolves to a small stand-in: `describe`, `it` (+ `.each`, `.skip`, `.only`),
//   `beforeEach`, `afterEach`, `vi.stubGlobal`, and the matchers the specs use (`toBe`, `toEqual`,
//   `toBeNull`, `toHaveLength`, `toMatchObject`, `expect.arrayContaining` / `objectContaining` / `any`). The matchers are real
//   checks: a spec assertion that fails under Node fails the generator (so a wrong platform or a
//   missing stub cannot silently record different outputs from the ones Vitest sees).
//
// Call `prepareHarvest` before the first Vue import, then `runSpecs` after.
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { SRC, srcUrl, stubModules } from "./parity-harness.mjs";

/** Exported function names of a TS module, read from its source. */
export function exportedFunctionNames(path) {
  const text = readFileSync(join(SRC, path), "utf8");
  const names = new Set();
  for (const [, name] of text.matchAll(/^export\s+(?:async\s+)?function\*?\s+([A-Za-z_$][\w$]*)/gm)) names.add(name);
  return [...names];
}

/** JSON-safe copy: `undefined` → dropped / null, Set → array, Map → entries, NaN / ±Infinity → `{"$number": "NaN"}`, functions → "<function>". */
export function plain(value, seen = new WeakSet()) {
  if (value === undefined) return null;
  if (value === null || typeof value === "string" || typeof value === "boolean") return value;
  if (typeof value === "number") {
    // JSON has no NaN / Infinity: tagged so a replay can rebuild the f64.
    if (!Number.isFinite(value)) return { $number: String(value) };
    return Object.is(value, -0) ? 0 : value;
  }
  if (typeof value === "bigint") return value.toString();
  if (typeof value === "function") return "<function>";
  if (typeof value !== "object") throw new Error(`spec-harvest: cannot record a ${typeof value}`);
  if (seen.has(value)) throw new Error("spec-harvest: cyclic value");
  seen.add(value);
  let out;
  if (Array.isArray(value)) out = value.map((v) => plain(v, seen));
  else if (value instanceof Set) out = [...value].map((v) => plain(v, seen));
  else if (value instanceof Map) out = [...value].map(([k, v]) => [plain(k, seen), plain(v, seen)]);
  else if (value instanceof RegExp) out = String(value);
  else {
    out = {};
    for (const [k, v] of Object.entries(value)) if (v !== undefined) out[k] = plain(v, seen);
  }
  seen.delete(value);
  return out;
}

const state = { depth: 0, test: null, cases: [], recording: false, platform: () => globalThis.navigator?.platform ?? "" };

/**
 * Replaces `modules` (paths under apps/desktop/src → function names, or "all") with recorders and
 * routes `vitest` to the stand-in. `extraStubs` are passed to `stubModules` unchanged. Returns a
 * function that maps a module path to its real exports (loaded lazily).
 */
export function prepareHarvest(modules, extraStubs = {}) {
  if (Object.keys(extraStubs).length) stubModules(extraStubs);
  // The recorder modules register the real namespace before any importer runs (a real module may
  // call another recorded module at load time), so they are built here rather than by
  // `stubModules`, whose stubs cannot reach the real exports synchronously.
  const realModules = (globalThis.__harvestReal ??= {});
  globalThis.__harvestRecord = (path, name, args) => record(path, name, args, realModules[path]?.[name]);
  const byUrl = new Map();
  for (const [path, list] of Object.entries(modules)) {
    const names = list === "all" ? exportedFunctionNames(path) : list;
    const real = `${srcUrl(path)}?parity-real`;
    const lines = [`import * as real from ${JSON.stringify(real)};`, `globalThis.__harvestReal[${JSON.stringify(path)}] = real;`];
    for (const name of names) lines.push(`export const ${name} = (...args) => globalThis.__harvestRecord(${JSON.stringify(path)}, ${JSON.stringify(name)}, args);`);
    lines.push(`export * from ${JSON.stringify(real)};`);
    byUrl.set(srcUrl(path), `data:text/javascript,${encodeURIComponent(lines.join("\n"))}`);
  }
  const vitestUrl = `data:text/javascript,${encodeURIComponent(
    ["describe", "it", "test", "expect", "beforeEach", "afterEach", "beforeAll", "afterAll", "vi"].map((n) => `export const ${n} = globalThis.__specHarvest.${n};`).join("\n"),
  )}`;
  registerHooks({
    resolve(specifier, context, next) {
      if (specifier === "vitest") return { url: vitestUrl, format: "module", shortCircuit: true };
      const result = next(specifier, context);
      const stub = byUrl.get(result.url);
      return stub ? { url: stub, format: "module", shortCircuit: true } : result;
    },
  });
  return {
    loadReal: async () => {
      for (const path of Object.keys(modules)) await import(srcUrl(path));
    },
  };
}

function record(path, name, args, real) {
  if (!real) throw new Error(`spec-harvest: ${path}.${name} called before loadReal()`);
  if (!state.recording || state.depth > 0) return real(...args);
  const entry = { test: state.test, module: path, fn: name, args: plain(args), platform: state.platform() };
  state.depth++;
  let result;
  try {
    result = real(...args);
  } catch (error) {
    state.depth--;
    entry.throws = String(error?.message ?? error);
    state.cases.push(entry);
    throw error;
  }
  state.depth--;
  if (result && typeof result.then === "function") {
    state.cases.push(entry);
    return result.then((value) => {
      entry.result = plain(value);
      return value;
    });
  }
  entry.result = plain(result);
  state.cases.push(entry);
  return result;
}

// ---------------------------------------------------------------------------------------------
// vitest stand-in
// ---------------------------------------------------------------------------------------------
const AsymmetricTag = Symbol("asymmetric");

function isPlainObject(v) {
  return v !== null && typeof v === "object" && !Array.isArray(v);
}

/** Vitest `toEqual`: recursive equality, `undefined` properties ignored. */
function equals(a, b) {
  if (b && b[AsymmetricTag]) return b[AsymmetricTag](a);
  if (Object.is(a, b)) return true;
  if (Array.isArray(a) || Array.isArray(b)) return Array.isArray(a) && Array.isArray(b) && a.length === b.length && a.every((v, i) => equals(v, b[i]));
  if (a instanceof Set && b instanceof Set) return a.size === b.size && [...a].every((v) => [...b].some((w) => equals(v, w)));
  if (a instanceof Map && b instanceof Map) return a.size === b.size && [...a].every(([k, v]) => b.has(k) && equals(v, b.get(k)));
  if (isPlainObject(a) && isPlainObject(b)) {
    const ka = Object.keys(a).filter((k) => a[k] !== undefined);
    const kb = Object.keys(b).filter((k) => b[k] !== undefined);
    return ka.length === kb.length && ka.every((k) => equals(a[k], b[k]));
  }
  return false;
}

/** Vitest `toMatchObject`: `expected`'s properties are a subset; arrays match element-wise. */
function matchesObject(actual, expected) {
  if (expected && expected[AsymmetricTag]) return expected[AsymmetricTag](actual);
  if (Array.isArray(expected)) return Array.isArray(actual) && actual.length === expected.length && expected.every((v, i) => matchesObject(actual[i], v));
  if (isPlainObject(expected)) return isPlainObject(actual) && Object.keys(expected).every((k) => matchesObject(actual[k], expected[k]));
  return equals(actual, expected);
}

const show = (v) => {
  try {
    return JSON.stringify(plain(v));
  } catch {
    return String(v);
  }
};

function expect(actual) {
  const make = (negate) => {
    const check = (ok, what, expected) => {
      if (ok === negate) throw new Error(`expect(${show(actual)})${negate ? ".not" : ""}.${what}(${expected === undefined ? "" : show(expected)}) failed`);
    };
    return {
      toBe: (e) => check(Object.is(actual, e), "toBe", e),
      toEqual: (e) => check(equals(actual, e), "toEqual", e),
      toStrictEqual: (e) => check(equals(actual, e), "toStrictEqual", e),
      toBeNull: () => check(actual === null, "toBeNull"),
      toBeUndefined: () => check(actual === undefined, "toBeUndefined"),
      toBeDefined: () => check(actual !== undefined, "toBeDefined"),
      toBeTruthy: () => check(!!actual, "toBeTruthy"),
      toBeFalsy: () => check(!actual, "toBeFalsy"),
      toHaveLength: (n) => check(actual?.length === n, "toHaveLength", n),
      toHaveProperty: (key, ...value) => check(actual != null && Object.prototype.hasOwnProperty.call(Object(actual), key) && (value.length === 0 || equals(actual[key], value[0])), "toHaveProperty", key),
      toBeGreaterThan: (n) => check(actual > n, "toBeGreaterThan", n),
      toBeGreaterThanOrEqual: (n) => check(actual >= n, "toBeGreaterThanOrEqual", n),
      toBeLessThan: (n) => check(actual < n, "toBeLessThan", n),
      toBeLessThanOrEqual: (n) => check(actual <= n, "toBeLessThanOrEqual", n),
      toBeCloseTo: (e, digits = 2) => check(Math.abs(actual - e) < 10 ** -digits / 2, "toBeCloseTo", e),
      toMatchObject: (e) => check(matchesObject(actual, e), "toMatchObject", e),
      toContain: (e) => check(typeof actual === "string" ? actual.includes(e) : [...actual].some((v) => Object.is(v, e)), "toContain", e),
      toMatch: (e) => check(typeof e === "string" ? actual.includes(e) : e.test(actual), "toMatch", String(e)),
      toThrow: (e) => {
        let threw = false;
        let message = "";
        try {
          actual();
        } catch (error) {
          threw = true;
          message = String(error?.message ?? error);
        }
        check(threw && (e === undefined || (typeof e === "string" ? message.includes(e) : e instanceof RegExp ? e.test(message) : true)), "toThrow", e === undefined ? undefined : String(e));
      },
    };
  };
  const matchers = make(false);
  matchers.not = make(true);
  return matchers;
}
expect.arrayContaining = (items) => ({ [AsymmetricTag]: (actual) => Array.isArray(actual) && items.every((item) => actual.some((v) => equals(v, item))) });
expect.objectContaining = (expected) => ({ [AsymmetricTag]: (actual) => actual !== null && typeof actual === "object" && Object.keys(expected).every((k) => equals(actual[k], expected[k])) });
expect.any = (ctor) => ({
  [AsymmetricTag]: (actual) => {
    if (ctor === String) return typeof actual === "string" || actual instanceof String;
    if (ctor === Number) return typeof actual === "number" || actual instanceof Number;
    if (ctor === Boolean) return typeof actual === "boolean" || actual instanceof Boolean;
    if (ctor === Function) return typeof actual === "function";
    if (ctor === Object) return actual !== null && typeof actual === "object";
    return actual instanceof ctor;
  },
});

let suite = null;
function freshSuite() {
  return { tests: [], beforeEach: [], afterEach: [], path: [] };
}

function formatTitle(title, row) {
  const values = Array.isArray(row) ? row : [row];
  let i = 0;
  return title.replace(/%[sdipjo#%]/g, (m) => (m === "%%" ? "%" : m === "%#" ? "0" : String(values[i++])));
}

function makeIt() {
  const it = (title, fn) => {
    suite.tests.push({ title: [...suite.path, title].join(" > "), fn, beforeEach: [...suite.beforeEach], afterEach: [...suite.afterEach] });
  };
  it.each =
    (rows) =>
    (title, fn) => {
      for (const row of rows) it(formatTitle(title, row), () => (Array.isArray(row) ? fn(...row) : fn(row)));
    };
  it.skip = () => {};
  it.skip.each = () => () => {};
  it.only = it;
  it.todo = () => {};
  return it;
}

function describe(title, fn) {
  suite.path.push(title);
  const savedBefore = suite.beforeEach.length;
  const savedAfter = suite.afterEach.length;
  fn();
  suite.beforeEach.length = savedBefore;
  suite.afterEach.length = savedAfter;
  suite.path.pop();
}
describe.each = (rows) => (title, fn) => {
  for (const row of rows) describe(formatTitle(title, row), () => (Array.isArray(row) ? fn(...row) : fn(row)));
};
describe.skip = () => {};

const it = makeIt();
globalThis.__specHarvest = {
  describe,
  it,
  test: it,
  expect,
  beforeEach: (fn) => suite.beforeEach.push(fn),
  afterEach: (fn) => suite.afterEach.push(fn),
  beforeAll: (fn) => fn(),
  afterAll: () => {},
  vi: {
    stubGlobal: (name, value) => Object.defineProperty(globalThis, name, { value, configurable: true, writable: true }),
    unstubAllGlobals: () => {},
  },
};

/**
 * Imports each spec (paths under apps/desktop/src), runs its tests in order and returns the
 * recorded cases. `before(test)` runs ahead of each test (reset shared state there). Throws when
 * any spec assertion fails.
 */
export async function runSpecs(specs, { before } = {}) {
  const failures = [];
  for (const spec of specs) {
    suite = freshSuite();
    await import(srcUrl(spec));
    for (const test of suite.tests) {
      const id = `${spec.replace(/^.*__tests__\//, "")} > ${test.title}`;
      await before?.(id);
      state.test = id;
      state.recording = true;
      try {
        for (const hook of test.beforeEach) await hook();
        await test.fn();
        for (const hook of test.afterEach) await hook();
      } catch (error) {
        failures.push(`${id}: ${error?.message ?? error}`);
      } finally {
        state.recording = false;
      }
    }
  }
  if (failures.length) throw new Error(`spec-harvest: ${failures.length} spec assertion(s) failed under Node:\n  ${failures.join("\n  ")}`);
  const cases = state.cases;
  state.cases = [];
  return cases;
}

/**
 * Calls a recorded function outside any spec (the generator's own matrix cases) without
 * recording it.
 */
export function quiet(fn) {
  const was = state.recording;
  state.recording = false;
  try {
    return fn();
  } finally {
    state.recording = was;
  }
}

/** A `navigator` whose `platform` the generator controls; other properties come from Node's. */
export function installPlatform(initial) {
  const real = globalThis.navigator;
  let platform = initial;
  const nav = new Proxy(
    {},
    {
      get(_, key) {
        if (key === "platform") return platform;
        const v = real?.[key];
        return typeof v === "function" ? v.bind(real) : v;
      },
    },
  );
  Object.defineProperty(globalThis, "navigator", { value: nav, configurable: true, writable: true });
  return (next) => {
    platform = next;
  };
}
