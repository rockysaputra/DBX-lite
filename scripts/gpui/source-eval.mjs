// Helpers for parity generators that must read code Vue does not export: SFC-local functions
// and module-private TS functions. They are cut out verbatim (so `--check` can pin their text),
// stripped of TypeScript by esbuild, and evaluated in a strict scope where every free name must
// be supplied by the generator.
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parse } from "vue/compiler-sfc";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
// esbuild 0.28.0 is installed as tsx's dependency (pnpm does not hoist it to the root).
const esbuild = createRequire(createRequire(join(root, "package.json")).resolve("tsx/package.json"))("esbuild");

/** The `<script setup>` (or `<script>`) text of an SFC. */
export function scriptOf(file) {
  const { descriptor, errors } = parse(readFileSync(file, "utf8"), { filename: file });
  if (errors.length) throw new Error(`${file}: ${errors[0]}`);
  const script = descriptor.scriptSetup?.content ?? descriptor.script?.content;
  if (!script) throw new Error(`${file}: no script block`);
  return script;
}

/** Verbatim `function <name>(…) {…}` from a script (string/comment-aware bracket scan). */
export function extractFunction(script, name, label) {
  const re = new RegExp(`(?:^|\\n)[ \\t]*((?:export\\s+)?(?:async\\s+)?function\\s+${name}\\s*[<(])`, "g");
  const hits = [...script.matchAll(re)];
  if (hits.length !== 1) throw new Error(`${label}: expected one function ${name}, found ${hits.length}`);
  const start = hits[0].index + hits[0][0].indexOf(hits[0][1]);
  let depth = 0;
  let seenBody = false;
  let inType = false; // a `{` at depth 0 after `:`, `|`, `&` or `<` opens a return-type literal, not the body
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
    if (c === "{") {
      if (depth === 0 && !inType) {
        const before = script.slice(start, i).trimEnd();
        if (/[:|&<,]$/.test(before)) inType = true;
        else seenBody = true;
      }
      depth++;
    } else if (c === "}" && inType && depth === 1) {
      depth--;
      inType = false;
    } else if (c === "(" || c === "[") depth++;
    else if (c === ")" || c === "]") depth--;
    else if (c === "}") {
      depth--;
      if (seenBody && depth === 0) return script.slice(start, i + 1);
    }
  }
  throw new Error(`${label}: unterminated function ${name}`);
}

/** ECMAScript built-ins the evaluated code may use without the scope naming them. */
const INTRINSICS = new Set(["undefined", "NaN", "Infinity", "Object", "Array", "String", "Number", "Boolean", "Math", "JSON", "Set", "Map", "WeakMap", "WeakSet", "RegExp", "Error", "TypeError", "Symbol", "Promise", "Date", "parseInt", "parseFloat", "isNaN", "isFinite", "encodeURIComponent", "decodeURIComponent"]);

/** `scope` behind a Proxy: reading a name it does not define (other than a JS built-in) throws with the name. */
export function strictScope(scope, label) {
  return new Proxy(scope, {
    has: (_, key) => typeof key === "string",
    get(target, key) {
      if (key === Symbol.unscopables) return undefined;
      if (!(key in target) && INTRINSICS.has(key)) return globalThis[key];
      if (!(key in target)) throw new Error(`${label}: reads "${String(key)}", which the scope does not define`);
      return target[key];
    },
    set(target, key, value) {
      if (!(key in target)) throw new Error(`${label}: writes "${String(key)}", which the scope does not define`);
      target[key] = value;
      return true;
    },
  });
}

/**
 * Evaluates the named functions (cut from `script`) together, so they can call each other, with
 * every other free name read from `scope` (strict). Returns `{ texts, fns }`: the verbatim source
 * of each function and the callable functions.
 */
export function evalLocalFunctions(script, names, scope, label) {
  const texts = Object.fromEntries(names.map((name) => [name, extractFunction(script, name, label)]));
  const js = names.map((name) => esbuild.transformSync(texts[name].replace(/^export\s+/, ""), { loader: "ts" }).code).join("\n");
  // The declarations live in the block inside `with`, so they find each other before the proxy.
  const body = `with (scope) { ${js}\nreturn { ${names.join(", ")} }; }`;
  const fns = new Function("scope", body)(strictScope(scope, label));
  return { texts, fns };
}
