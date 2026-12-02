// Shared plumbing for the parity generators that run Vue composables, Pinia stores and
// DataGrid.vue's script-local functions under Node (edit-parity.mjs, tabs-parity.mjs).
//
// - `stubModules`: replaces whole Vue modules (stores, the backend API, Tauri plugins) the way
//   the Vue specs' `vi.mock` does, through an in-thread `module.registerHooks` resolve hook. A
//   stub is matched on the resolved file URL, so every import spelling of the module is covered.
//   Each stubbed export routes into `globalThis.__parity`, and a stub that the generator did not
//   script throws with its name (no silent `undefined`).
// - `strict`: a Proxy that throws when code reads a name the stand-in does not define.
// - `sfcDeclaration` / `evalSfcFunction`: the verbatim text of a `function name(…) {…}` or
//   `const name = …;` in an SFC `<script setup>`, and that text compiled (esbuild, TS → JS) and
//   run with every free name routed through a strict scope.
// - `runInSetup`: runs a composable inside a real component setup (SSR render, no DOM) with the
//   given plugins, so `useI18n` and friends work.
// - `installLocalStorage`, `fixedClock`, `sortKeys`, `writeOrCheck`.
import { createHash } from "node:crypto";
import { createRequire, registerHooks } from "node:module";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { readCurrent } from "./check-source.mjs";

export const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
export const SRC = join(ROOT, "apps/desktop/src");
export const srcUrl = (path) => pathToFileURL(join(SRC, path)).href;
export const importVue = (path) => import(srcUrl(path));

// esbuild 0.28.0 is installed as tsx's dependency (pnpm does not hoist it to the root).
const requireFromRoot = createRequire(join(ROOT, "package.json"));
const esbuild = createRequire(requireFromRoot.resolve("tsx/package.json"))("esbuild");

globalThis.__parity ??= { handlers: {} };

/** Calls the generator's handler for `module.name`, or throws when it scripted none. */
globalThis.__parity.call = (module, name, args) => {
  const handler = globalThis.__parity.handlers[module]?.[name];
  if (!handler) throw new Error(`parity stub: ${module}.${name} was called but the generator scripted no handler`);
  return handler(...args);
};

/** Names exported by a TS module, read from its source (`export const|function|class|async function`). */
export function exportedNames(path) {
  const text = readFileSync(join(SRC, path), "utf8");
  const names = new Set();
  for (const [, name] of text.matchAll(/^export\s+(?:async\s+)?(?:const|let|function\*?|class)\s+([A-Za-z_$][\w$]*)/gm)) names.add(name);
  return [...names];
}

/**
 * Replaces Vue modules. `stubs` maps a path under apps/desktop/src (e.g. "stores/connectionStore.ts")
 * to `{ names, keep? }`: every name in `names` becomes a function that calls
 * `__parity.handlers[path][name]`; with `keep: true` the module's other exports are re-exported
 * from the real file. Must run before the first import of any module that imports a stub.
 */
export function stubModules(stubs) {
  const byUrl = new Map();
  for (const [path, { names, keep, values }] of Object.entries(stubs)) {
    const real = srcUrl(path);
    const lines = names.map((name) => `export const ${name} = (...args) => globalThis.__parity.call(${JSON.stringify(path)}, ${JSON.stringify(name)}, args);`);
    for (const [name, json] of Object.entries(values ?? {})) lines.push(`export const ${name} = ${JSON.stringify(json)};`);
    if (keep) lines.push(`export * from ${JSON.stringify(`${real}?parity-real`)};`);
    byUrl.set(real, `data:text/javascript,${encodeURIComponent(lines.join("\n"))}`);
  }
  registerHooks({
    resolve(specifier, context, next) {
      const result = next(specifier, context);
      const stub = byUrl.get(result.url);
      if (stub) return { url: stub, format: "module", shortCircuit: true };
      // Node cannot load SFCs. A component imported by a module under test becomes an inert
      // component: a case that mounts one (only dialogs do) renders nothing.
      if (result.url.startsWith("file:") && result.url.endsWith(".vue")) {
        const name = result.url.split("/").pop().replace(/\.vue$/, "");
        return { url: `data:text/javascript,${encodeURIComponent(`export default { name: ${JSON.stringify(name)}, render: () => null };`)}`, format: "module", shortCircuit: true };
      }
      return result;
    },
  });
}

/** `target` behind a Proxy: reading a name it does not define throws with that name. */
export function strict(target, label) {
  return new Proxy(target, {
    get(object, key) {
      if (typeof key === "symbol" || key === "then" || key === "toJSON") return object[key];
      if (!(key in object)) throw new Error(`${label}: read "${String(key)}", which the stand-in does not define`);
      return object[key];
    },
  });
}

export function sfcScript(path) {
  const { parse } = requireFromRoot("vue/compiler-sfc");
  const file = join(SRC, path);
  const { descriptor, errors } = parse(readFileSync(file, "utf8"), { filename: file });
  if (errors.length) throw new Error(`${path}: ${errors[0]}`);
  const script = descriptor.scriptSetup?.content ?? descriptor.script?.content;
  if (!script) throw new Error(`${path}: no script block`);
  return script;
}

/**
 * Verbatim text of `function <name>(…) {…}` or `const <name> … ;` in `script`, found by a bracket
 * scan that skips strings, template literals and comments (as in connection-parity.mjs).
 */
export function sfcDeclaration(script, name, label = "SFC") {
  const re = new RegExp(`(?:^|\\n)[ \\t]*((?:async\\s+)?function\\s+${name}\\s*[(<]|const\\s+${name}\\b\\s*[:=])`, "g");
  const hits = [...script.matchAll(re)];
  if (hits.length !== 1) throw new Error(`${label}: expected one declaration of ${name}, found ${hits.length}`);
  const start = hits[0].index + hits[0][0].indexOf(hits[0][1]);
  const isFunction = /function/.test(hits[0][1]);
  let depth = 0;
  for (let i = start; i < script.length; i++) {
    const c = script[i];
    if (c === "/" && script[i + 1] === "/") {
      i = script.indexOf("\n", i);
      continue;
    }
    if (c === "/" && script[i + 1] === "*") {
      i = script.indexOf("*/", i) + 1;
      continue;
    }
    if (c === '"' || c === "'" || c === "`") {
      for (i++; i < script.length && script[i] !== c; i++) if (script[i] === "\\") i++;
      continue;
    }
    if (c === "(" || c === "[" || c === "{") depth++;
    if (c === ")" || c === "]" || c === "}") {
      depth--;
      if (isFunction && depth === 0 && c === "}") return script.slice(start, i + 1);
    }
    if (!isFunction && depth === 0 && c === ";") return script.slice(start, i + 1);
  }
  throw new Error(`${label}: unterminated declaration ${name}`);
}

export const sha256 = (text) => createHash("sha256").update(text).digest("hex");

/**
 * Compiles a declaration from `sfcDeclaration` and returns its value (the function, or the
 * `const` initializer). Free names resolve through `scope`, which throws on unknown names.
 */
export function evalSfcDeclaration(source, name, scope, label) {
  const { code } = esbuild.transformSync(`function __parityWrap() {\n${source}\nreturn ${name};\n}`, { loader: "ts", target: "es2022" });
  // Sloppy-mode Function so `with` can route every free name through the strict scope.
  const fn = new Function("scope", `with (scope) { ${code}\nreturn __parityWrap(); }`);
  const strictScope = new Proxy(scope, {
    has: (_, key) => typeof key === "string" && key !== "__parityWrap",
    get(target, key) {
      if (key === Symbol.unscopables) return undefined;
      if (!(key in target)) {
        if (key in globalThis) return globalThis[key];
        throw new Error(`${label}: ${name} reads "${String(key)}", which the scope does not define`);
      }
      return target[key];
    },
    set(target, key, value) {
      target[key] = value;
      return true;
    },
  });
  return fn(strictScope);
}

/** Runs `fn` inside a component `setup()` (server render, no DOM) with `plugins` installed. */
export async function runInSetup(fn, plugins = []) {
  const { createSSRApp, h } = requireFromRoot("vue");
  const { renderToString } = requireFromRoot("vue/server-renderer");
  let value;
  const app = createSSRApp({
    setup() {
      value = fn();
      return () => h("div");
    },
  });
  for (const plugin of plugins) app.use(plugin);
  await renderToString(app);
  return value;
}

/** An in-memory `localStorage` (safeStorage.ts reads `globalThis.localStorage`). */
export function installLocalStorage() {
  const map = new Map();
  const storage = {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => void map.set(k, String(v)),
    removeItem: (k) => void map.delete(k),
    clear: () => map.clear(),
    key: (i) => [...map.keys()][i] ?? null,
    get length() {
      return map.size;
    },
  };
  Object.defineProperty(globalThis, "localStorage", { value: storage, configurable: true, writable: true });
  return storage;
}

/** Freezes `Date.now()` and `new Date()` (no arguments) at `iso`; returns a setter to move it. */
export function fixedClock(iso) {
  const RealDate = Date;
  let now = new RealDate(iso).getTime();
  class FixedDate extends RealDate {
    constructor(...args) {
      super(...(args.length ? args : [now]));
    }
    static now() {
      return now;
    }
  }
  globalThis.Date = FixedDate;
  return (nextIso) => {
    now = new RealDate(nextIso).getTime();
  };
}

/** Object keys sorted recursively (arrays keep their order), `undefined` dropped. */
export function sortKeys(value) {
  if (Array.isArray(value)) return value.map(sortKeys);
  if (value && typeof value === "object") {
    return Object.fromEntries(
      Object.keys(value)
        .sort()
        .filter((k) => value[k] !== undefined)
        .map((k) => [k, sortKeys(value[k])]),
    );
  }
  return value;
}

/** Writes `fixture` to `output`, or with `--check` fails when the file differs. */
export function writeOrCheck(output, fixture, script) {
  const text = JSON.stringify(sortKeys(fixture), null, 2) + "\n";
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
  // Stores leave debounce timers behind (tab persistence, cache trims) that touch browser globals.
  process.exit(0);
}
