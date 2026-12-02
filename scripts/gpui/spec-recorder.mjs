// Records the calls that Vue's own vitest specs make into the `lib/` modules a parity generator
// covers, so the Rust replay gets every input the Vue authors thought worth testing, with the
// output of the real code (not the spec's expectation).
//
// - `vitest` is replaced by a shim: `describe`/`it`/`test` (with `.each`, `.skip`, `.only`,
//   `.todo`), hooks, a minimal `vi` (fn, spyOn, timers as no-ops) and a soft `expect` whose matchers
//   never throw. A failing assertion therefore never cuts a test short, and every call the test
//   makes is recorded.
// - Each covered module is swapped (resolve hook, same as parity-harness `stubModules`) for a wrapper
//   that re-exports the real module and wraps the named functions. Only outermost calls are
//   recorded: a wrapped function that calls another wrapped function records one call.
// - `toFixtureValue` turns arguments and results into JSON. Maps, Sets, RegExps, functions and
//   CodeMirror states get `$`-tagged forms; a call whose input holds a function or an opaque object
//   is marked `opaque: true` (the Rust replay skips it).
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { relative } from "node:path";
import { compactJson } from "./compact-json.mjs";
import { SRC, sortKeys, srcUrl } from "./parity-harness.mjs";
import { readCurrent } from "./check-source.mjs";

const rec = (globalThis.__specRecorder ??= { calls: [], depth: 0, test: null, spec: null, wrapped: new Map() });

/** Registers the wrappers and the vitest shim. `modules` maps a path under apps/desktop/src to function names. */
export function installSpecRecorder(modules) {
  const byUrl = new Map();
  for (const [path, names] of Object.entries(modules)) {
    const real = srcUrl(path);
    const lines = [`import * as real from ${JSON.stringify(`${real}?spec-real`)};`, `export * from ${JSON.stringify(`${real}?spec-real`)};`];
    for (const name of names) lines.push(`export const ${name} = globalThis.__specRecorder.wrap(${JSON.stringify(path)}, ${JSON.stringify(name)}, real.${name});`);
    byUrl.set(real, `data:text/javascript,${encodeURIComponent(lines.join("\n"))}`);
  }
  const shimUrl = new URL("./vitest-shim.mjs", import.meta.url).href;
  registerHooks({
    resolve(specifier, context, next) {
      if (specifier === "vitest") return { url: shimUrl, format: "module", shortCircuit: true };
      const result = next(specifier, context);
      const wrapper = byUrl.get(result.url);
      return wrapper ? { url: wrapper, format: "module", shortCircuit: true } : result;
    },
  });
}

rec.wrap = (module, name, fn) => {
  if (typeof fn !== "function") throw new Error(`spec-recorder: ${module} has no function ${name}`);
  return function wrapped(...args) {
    if (rec.depth > 0 || !rec.test) return fn.apply(this, args);
    const entry = { module, fn: name, args: args.map((a) => toFixtureValue(a)), spec: rec.spec, test: rec.test };
    rec.calls.push(entry);
    rec.depth++;
    try {
      const result = fn.apply(this, args);
      if (result && typeof result.then === "function") {
        // Async functions: the resolved value (the spec awaits it before the test ends).
        entry.result = { $promise: true };
        return result.then(
          (value) => {
            entry.result = toFixtureValue(value);
            return value;
          },
          (error) => {
            delete entry.result;
            entry.error = String(error?.message ?? error);
            throw error;
          },
        );
      }
      entry.result = toFixtureValue(result);
      return result;
    } catch (error) {
      entry.error = String(error?.message ?? error);
      throw error;
    } finally {
      rec.depth--;
    }
  };
};

/** True when a recorded call holds a function, an opaque object or an unresolved promise. */
export const isOpaqueCall = (entry) => hasOpaque(entry.args) || hasOpaque(entry.result);

function hasOpaque(value) {
  if (!value || typeof value !== "object") return false;
  if (Array.isArray(value)) return value.some(hasOpaque);
  if ("$fn" in value || "$opaque" in value || "$promise" in value || "$cycle" in value) return true;
  return Object.values(value).some(hasOpaque);
}

/** JSON form of a JS value (see the header). */
export function toFixtureValue(value, seen = new WeakSet()) {
  if (value === undefined) return null;
  if (value === null || typeof value === "string" || typeof value === "boolean") return value;
  if (typeof value === "number") return Number.isFinite(value) ? value : { $number: String(value) };
  if (typeof value === "bigint") return { $bigint: value.toString() };
  if (typeof value === "symbol") return { $opaque: "symbol" };
  if (typeof value === "function") return { $fn: value.name || "anonymous" };
  if (seen.has(value)) return { $cycle: true };
  seen.add(value);
  try {
    if (Array.isArray(value)) return value.map((v) => toFixtureValue(v, seen));
    if (value instanceof Map) return { $map: [...value.entries()].map(([k, v]) => [toFixtureValue(k, seen), toFixtureValue(v, seen)]) };
    if (value instanceof Set) return { $set: [...value].map((v) => toFixtureValue(v, seen)) };
    if (value instanceof RegExp) return { $regexp: value.source, flags: value.flags };
    if (value instanceof Date) return { $date: value.toISOString() };
    if (value instanceof Error) return { $error: value.message };
    // CodeMirror EditorState: the document and the selection are what the lib functions read.
    if (value.doc && value.selection && typeof value.field === "function") {
      return { $editorState: { doc: value.doc.toString(), selection: value.selection.ranges.map((r) => ({ anchor: r.anchor, head: r.head })), main: value.selection.mainIndex } };
    }
    if (value.state && typeof value.dispatch === "function") return { $opaque: "EditorView" };
    if (typeof value.sliceString === "function" && typeof value.lineAt === "function") return { $text: value.toString() };
    const proto = Object.getPrototypeOf(value);
    if (proto !== Object.prototype && proto !== null) {
      if (value instanceof Uint8Array) return { $bytes: Buffer.from(value).toString("hex") };
      return { $opaque: proto?.constructor?.name ?? "object" };
    }
    const out = {};
    for (const key of Object.keys(value)) {
      const v = value[key];
      if (v === undefined) continue;
      out[key] = toFixtureValue(v, seen);
    }
    return out;
  } finally {
    seen.delete(value);
  }
}

/** Imports each spec (paths under apps/desktop/src), runs its tests in order, returns the recorded calls. */
export async function runSpecs(specs, { timeoutMs = 5000 } = {}) {
  const shim = await import("./vitest-shim.mjs");
  const summary = [];
  for (const spec of specs) {
    shim.resetSuite();
    rec.spec = spec;
    await import(srcUrl(spec));
    const tests = shim.collected();
    let ran = 0;
    for (const t of tests) {
      rec.test = t.name;
      try {
        for (const hook of t.before) await hook();
        await Promise.race([Promise.resolve().then(() => t.fn()), new Promise((_, reject) => setTimeout(() => reject(new Error("spec-recorder timeout")), timeoutMs).unref())]);
      } catch {
        // A test that throws still keeps the calls it made before throwing.
      } finally {
        for (const hook of t.after) {
          try {
            await hook();
          } catch {
            // ignore
          }
        }
        rec.test = null;
      }
      ran++;
    }
    summary.push({ spec, tests: ran });
  }
  rec.spec = null;
  for (const call of rec.calls) if (isOpaqueCall(call)) call.opaque = true;
  return { calls: rec.calls, summary };
}

export const specLabel = (path) => relative(SRC, path);

/**
 * Groups recorded calls by `module#fn`. A call whose JSON exceeds `maxBytes` is a performance input
 * (100k-character SQL, megabyte paste sources) and is counted in `skippedLarge` instead. `mapResult`
 * may shrink a result (for example drop a token list that another key replays).
 */
export function groupSpecCalls(calls, { maxBytes = 16 * 1024, mapResult = (r) => r } = {}) {
  const specCalls = {};
  const skippedLarge = {};
  for (const call of calls) {
    const key = `${call.module}#${call.fn}`;
    const entry = { spec: call.spec, test: call.test, args: call.args, ...(call.error !== undefined ? { error: call.error } : { result: mapResult(call.result) }) };
    if (call.opaque) entry.opaque = true;
    if (/[^\x00-\x7f]/.test(JSON.stringify(call.args))) entry.nonAscii = true;
    if (JSON.stringify(entry).length > maxBytes) {
      skippedLarge[key] = (skippedLarge[key] ?? 0) + 1;
      continue;
    }
    (specCalls[key] ??= []).push(entry);
  }
  return { specCalls, skippedLarge, maxCallBytes: maxBytes };
}

/** `writeOrCheck` with sorted keys and the compact layout of compact-json.mjs (one case per line where it fits). */
export function writeOrCheckCompact(output, fixture, script) {
  const text = compactJson(sortKeys(fixture));
  const name = output.split("/").pop();
  if (process.argv.includes("--check")) {
    const current = readCurrent(output);
    if (current !== text) {
      console.error(`${name} is stale or missing.`);
      console.error(`Regenerate: TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx ${script}`);
      process.exit(1);
    }
    console.log(`${name} is up to date`);
  } else {
    writeFileSync(output, text);
    console.log(`wrote ${output}`);
  }
  // Vue composables and stores can leave timers behind.
  process.exit(0);
}
