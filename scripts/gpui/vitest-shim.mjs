// Minimal stand-in for `vitest`, used by spec-recorder.mjs to run Vue specs under plain Node.
// Assertions are soft: every matcher returns without throwing, because the recorder only needs the
// calls a test makes. Timers are real; `vi.useFakeTimers` and friends are no-ops.
let tests = [];
let stack = [{ name: "", before: [], after: [] }];

export function resetSuite() {
  tests = [];
  stack = [{ name: "", before: [], after: [] }];
}
export const collected = () => tests;

const fullName = (name) => [...stack.map((s) => s.name).filter(Boolean), name].join(" > ");
const format = (title, args) => {
  let i = 0;
  return String(title).replace(/%[sdifjo#%]/g, (m) => (m === "%%" ? "%" : m === "%#" ? String(i) : JSON.stringify(args[i++] ?? null)?.replace(/^"|"$/g, "")));
};

function addTest(name, fn) {
  if (typeof fn !== "function") return;
  const before = stack.flatMap((s) => s.before);
  const after = stack.flatMap((s) => s.after).reverse();
  tests.push({ name: fullName(String(name)), fn, before, after });
}

function withEach(base) {
  base.each = (table, ...rest) => (title, fn) => {
    const rows = Array.isArray(table) ? table : [table, ...rest];
    rows.forEach((row, index) => {
      const args = Array.isArray(row) ? row : [row];
      const name = format(title, args).replace(/\$(\w+)/g, (_, k) => (row && typeof row === "object" && k in row ? String(row[k]) : `$${k}`));
      base(`${name} [${index}]`, () => fn(...args));
    });
  };
  base.skip = () => {};
  base.only = base;
  base.todo = () => {};
  base.concurrent = base;
  base.skipIf = () => base;
  base.runIf = (cond) => (cond ? base : () => {});
  return base;
}

export const it = withEach((name, fn, maybeFn) => addTest(name, typeof fn === "function" ? fn : maybeFn));
export const test = it;
export const describe = withEach((name, fn, maybeFn) => {
  stack.push({ name: String(name), before: [], after: [] });
  try {
    (typeof fn === "function" ? fn : maybeFn)?.();
  } finally {
    stack.pop();
  }
});
export const suite = describe;
export const beforeEach = (fn) => stack.at(-1).before.push(fn);
export const afterEach = (fn) => stack.at(-1).after.push(fn);
export const beforeAll = (fn) => stack.at(-1).before.push(onceFn(fn));
export const afterAll = () => {};
function onceFn(fn) {
  let done = false;
  return async () => {
    if (done) return;
    done = true;
    await fn();
  };
}

const softMatchers = new Proxy(function () {}, {
  get: (_, key) => (key === "then" ? undefined : softMatchers),
  apply: () => softMatchers,
});
const asymmetric = new Proxy(function () {}, {
  get: (_, key) => (key === "then" ? undefined : asymmetric),
  apply: () => ({ $asymmetric: true }),
});
export const expect = new Proxy(() => softMatchers, {
  get: (_, key) => (key === "poll" || key === "soft" ? () => softMatchers : key === "then" ? undefined : asymmetric),
});
export const assert = new Proxy(() => {}, { get: () => () => {} });

function mockFn(impl) {
  let implementation = impl;
  const once = [];
  const fn = function (...args) {
    fn.mock.calls.push(args);
    const next = once.length ? once.shift() : implementation;
    const value = next ? next.apply(this, args) : undefined;
    fn.mock.results.push({ type: "return", value });
    return value;
  };
  fn.mock = { calls: [], results: [] };
  fn.mockImplementation = (f) => ((implementation = f), fn);
  fn.mockImplementationOnce = (f) => (once.push(f), fn);
  fn.mockReturnValue = (v) => ((implementation = () => v), fn);
  fn.mockReturnValueOnce = (v) => (once.push(() => v), fn);
  fn.mockResolvedValue = (v) => ((implementation = () => Promise.resolve(v)), fn);
  fn.mockResolvedValueOnce = (v) => (once.push(() => Promise.resolve(v)), fn);
  fn.mockRejectedValue = (v) => ((implementation = () => Promise.reject(v)), fn);
  fn.mockReset = () => ((fn.mock.calls = []), (implementation = undefined), fn);
  fn.mockClear = () => ((fn.mock.calls = []), fn);
  fn.mockRestore = () => fn;
  return fn;
}

export const vi = {
  fn: mockFn,
  spyOn(object, key) {
    const original = object[key];
    const spy = mockFn((...args) => original?.apply(object, args));
    try {
      object[key] = spy;
    } catch {
      // read-only export: keep the original
    }
    spy.mockRestore = () => ((object[key] = original), spy);
    return spy;
  },
  useFakeTimers: () => vi,
  useRealTimers: () => vi,
  advanceTimersByTime: () => vi,
  advanceTimersByTimeAsync: async () => vi,
  runAllTimers: () => vi,
  runAllTimersAsync: async () => vi,
  getTimerCount: () => 0,
  setSystemTime: () => vi,
  stubGlobal: (name, value) => ((globalThis[name] = value), vi),
  unstubAllGlobals: () => vi,
  resetModules: () => vi,
  restoreAllMocks: () => vi,
  clearAllMocks: () => vi,
  resetAllMocks: () => vi,
  mock: () => {
    throw new Error("vitest-shim: vi.mock is not supported; leave that spec out");
  },
  waitFor: async (fn) => fn(),
};
export default { it, test, describe, expect, vi, beforeEach, afterEach, beforeAll, afterAll };
