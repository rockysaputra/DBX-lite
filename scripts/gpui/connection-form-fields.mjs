#!/usr/bin/env node
// Records which rows and tabs ConnectionDialog.vue shows for each Lite form variant, read from
// the template itself, as crates/dbx-gpui/tests/fixtures/connection-form-fields.json. The GPUI
// port (crates/dbx-gpui/src/connections/form_rows.rs) must list the same rows in the same order.
//
// - A row is an element inside one of the four config `TabsContent` blocks (CD:5990-8924) whose
//   class has `grid-cols-4`, or any direct child element of a `connection-form-body`. A row's
//   own children are never rows. `<template>`, `class="contents"` wrappers and inlined
//   components (SpannerConnectionFields.vue) are transparent.
// - Row id: the row's first label in document order: `t("key")` gives the key, another
//   interpolation gives `expr:<source>`, literal text gives `text:<text>`. A row whose first child
//   is an empty `<span/>` is a hint row, `hint:<first t() key>`. A non-inlined component is
//   `component:<Name>`.
// - Visibility: every v-if / v-else-if / v-else chain and v-show on the row and its ancestors,
//   evaluated in order like Vue (outer first, earlier branches first) against the variant
//   context in scripts/gpui/fixtures/connection-form-context.mjs. Reading a name the context does
//   not define throws, naming it.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/connection-form-fields.mjs [--check] [--out <file>]
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parse } from "vue/compiler-sfc";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const src = join(root, "apps/desktop/src");
export const OUTPUT = join(root, "crates/dbx-gpui/tests/fixtures/connection-form-fields.json");
const DIALOG = join(src, "components/connection/ConnectionDialog.vue");
const SPANNER = join(src, "components/connection/SpannerConnectionFields.vue");
// Read by lib/database/databaseDriverManifest.ts:2.
const DRIVER_MANIFEST = join(root, "crates/dbx-core/assets/database-drivers.manifest.json");
export const TABS = ["connection", "tls", "transport", "advanced"];

const ROOT = 0, ELEMENT = 1, TEXT = 2, COMMENT = 3, INTERPOLATION = 5, ATTRIBUTE = 6, DIRECTIVE = 7;
const TEMPLATE = 3, COMPONENT = 1;
const staticAttr = (n, name) => (n.props || []).find((p) => p.type === ATTRIBUTE && p.name === name)?.value?.content ?? "";
const directive = (n, name) => (n.props || []).find((p) => p.type === DIRECTIVE && p.name === name);
const hasClass = (n, c) => staticAttr(n, "class").split(/\s+/).includes(c);
const blank = (n) => n.type === COMMENT || (n.type === TEXT && !n.content.trim());
const T_CALL = /(?<![\w$.])t\(\s*(["'`])([^"'`]+)\1/;
const T_CALL_ONLY = new RegExp(`^${T_CALL.source}[^?:]*\\)$`);

export function templateAst(source, file = "template") {
  const { descriptor, errors } = parse(source, { filename: file });
  if (errors.length) throw new Error(`${file}: ${errors[0].message ?? errors[0]}`);
  return descriptor.template.ast;
}

/** The v-if chain / v-show guards an element adds, in Vue's evaluation order. */
function guardsOf(siblings, index, file) {
  const n = siblings[index];
  const at = `${file}:${n.loc.start.line}`;
  const own = directive(n, "if") ?? directive(n, "else-if");
  const guards = [];
  if (own || directive(n, "else")) {
    const prev = [];
    if (!directive(n, "if")) {
      for (let i = index - 1; ; i--) {
        if (i < 0) throw new Error(`${at}: v-else without v-if`);
        const s = siblings[i];
        if (blank(s)) continue;
        const d = s.type === ELEMENT && (directive(s, "if") ?? directive(s, "else-if"));
        if (!d) throw new Error(`${at}: v-else without v-if`);
        prev.unshift(d.exp.content);
        if (directive(s, "if")) break;
      }
    }
    guards.push({ prev, exp: own ? own.exp.content : null, at });
  }
  const show = directive(n, "show");
  if (show) guards.push({ prev: [], exp: show.exp.content, at });
  return guards;
}

/** First label token of an element subtree, in document order. */
function firstLabel(node) {
  for (const p of node.props || []) {
    if (p.type === DIRECTIVE && p.name === "bind" && p.exp) {
      const m = p.exp.content.match(T_CALL);
      if (m) return m[2];
    }
  }
  for (const ch of node.children || []) {
    if (ch.type === TEXT && ch.content.trim()) return `text:${ch.content.trim().replace(/\s+/g, " ")}`;
    if (ch.type === INTERPOLATION) {
      const source = ch.content.content.trim().replace(/\s+/g, " ");
      const m = source.match(T_CALL_ONLY);
      return m ? m[2] : `expr:${source}`;
    }
    if (ch.type === ELEMENT) {
      const label = firstLabel(ch);
      if (label) return label;
    }
  }
  return null;
}

function rowId(node, at) {
  const first = (node.children || []).find((c) => !blank(c));
  if (first?.type === ELEMENT && first.tag === "span" && !(first.children || []).some((c) => !blank(c))) {
    const m = node.loc.source.match(T_CALL);
    if (!m) throw new Error(`${at}: hint row without a t() key`);
    return `hint:${m[2]}`;
  }
  if (node.tagType === COMPONENT && !(node.children || []).length) return `component:${node.tag}`;
  const label = firstLabel(node);
  if (!label) throw new Error(`${at}: row without a label`);
  return label;
}

/**
 * Rows per tab and the tab triggers, each with its guards. `components` maps a component tag to
 * `[file, ast]` to inline in place of the tag.
 */
export function extractRows(ast, { file = "CD", components = {} } = {}) {
  const tabs = {};
  const triggers = [];
  const transparent = (n) => n.tagType === TEMPLATE || hasClass(n, "contents") || !!components[n.tag];
  function visit(node, ctx) {
    const [childFile, children] = components[node.tag] ? [components[node.tag][0], [components[node.tag][1]]] : [ctx.file, node.children || []];
    children.forEach((ch, i) => {
      if (ch.type !== ELEMENT && ch.type !== ROOT) return;
      const at = `${childFile}:${ch.loc.start.line}`;
      const guards = ch.type === ELEMENT ? [...ctx.guards, ...guardsOf(children, i, childFile)] : ctx.guards;
      if (ch.tag === "TabsTrigger" && TABS.includes(staticAttr(ch, "value"))) triggers.push({ tab: staticAttr(ch, "value"), guards });
      let next = { ...ctx, file: childFile, guards };
      if (ch.tag === "TabsContent" && TABS.includes(staticAttr(ch, "value"))) {
        next = { ...next, tab: staticAttr(ch, "value") };
        if (tabs[next.tab]) throw new Error(`${at}: second TabsContent for ${next.tab}`);
        tabs[next.tab] = [];
      } else if (ctx.tab && ch.type === ELEMENT && !transparent(ch) && (hasClass(ch, "grid-cols-4") || ctx.bodyDirect)) {
        if (ctx.inFor) throw new Error(`${at}: row inside v-for`);
        tabs[ctx.tab].push({ id: rowId(ch, at), guards, at });
        return; // a row's children are never rows
      }
      next.bodyDirect = !!ctx.tab && ch.type === ELEMENT && (hasClass(ch, "connection-form-body") || (ctx.bodyDirect && transparent(ch)));
      next.inFor = ctx.inFor || !!directive(ch, "for");
      visit(ch, next);
    });
  }
  visit(ast, { file, guards: [], tab: null, bodyDirect: false, inFor: false });
  for (const tab of TABS) {
    if (!tabs[tab]) throw new Error(`no TabsContent for ${tab}`);
    if (!triggers.some((t) => t.tab === tab)) throw new Error(`no TabsTrigger for ${tab}`);
  }
  return { tabs, triggers };
}

/** `context` behind a Proxy: reading a name it does not define throws with the name. */
export function strictScope(context, label) {
  return new Proxy(context, {
    has: (_, key) => typeof key === "string",
    get(target, key) {
      if (key === Symbol.unscopables) return undefined;
      if (!(key in target)) throw new Error(`${label}: the template reads "${String(key)}", which the context does not define`);
      return target[key];
    },
  });
}

const compiled = new Map();
function evaluate(expression, scope, at) {
  let fn = compiled.get(expression);
  if (!fn) {
    // Sloppy-mode Function so `with` can route every free name through the strict scope.
    fn = new Function("scope", `with (scope) { return (${expression}); }`);
    compiled.set(expression, fn);
  }
  try {
    return fn(scope);
  } catch (error) {
    error.message = `${at} \`${expression}\`: ${error.message}`;
    throw error;
  }
}

/** Vue's rendering decision for a guard list: outer first, a v-else-if only after its earlier branches fail. */
function visible(guards, scope) {
  for (const { prev, exp, at } of guards) {
    for (const p of prev) if (evaluate(p, scope, at)) return false;
    if (exp !== null && !evaluate(exp, scope, at)) return false;
  }
  return true;
}

/** `{tabs, connection, tls, transport, advanced}` for one context. */
export function manifestFor(extracted, context, label) {
  const scope = strictScope(context, label);
  const out = { tabs: extracted.triggers.filter((t) => visible(t.guards, scope)).map((t) => t.tab) };
  for (const tab of TABS) {
    out[tab] = extracted.tabs[tab].filter((row) => visible(row.guards, scope)).map((row) => row.id);
    const dup = out[tab].find((id, i) => out[tab].indexOf(id) !== i);
    if (dup) throw new Error(`${label}: row id ${dup} appears twice on the ${tab} tab`);
  }
  return out;
}

/** The CD text a context definition copies must still be in CD. */
function checkMirrored(dialogSource, mirrored, tlsTypes) {
  const missing = mirrored.filter((text) => !dialogSource.includes(text) && !readFileSync(SPANNER, "utf8").includes(text));
  if (missing.length) throw new Error(`ConnectionDialog.vue changed; revisit connection-form-context.mjs and form_rows.rs:\n${missing.join("\n")}`);
  const block = dialogSource.match(/const tlsCapableDatabaseTypes = new Set<DatabaseType>\(\[([^\]]*)\]\)/);
  const cdTypes = block ? [...block[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]) : null;
  if (JSON.stringify(cdTypes) !== JSON.stringify(tlsTypes)) throw new Error("tlsCapableDatabaseTypes changed in ConnectionDialog.vue");
}

export async function generate() {
  const contextModule = await import("./fixtures/connection-form-context.mjs");
  const load = (path) => import(pathToFileURL(join(src, path)).href);
  const dialogSource = readFileSync(DIALOG, "utf8");
  checkMirrored(dialogSource, contextModule.MIRRORED, contextModule.TLS_CAPABLE_DATABASE_TYPES);
  const extracted = extractRows(templateAst(dialogSource, "CD"), {
    file: "CD",
    components: { SpannerConnectionFields: ["SpannerConnectionFields.vue", templateAst(readFileSync(SPANNER, "utf8"), "SpannerConnectionFields.vue")] },
  });
  const helpers = await contextModule.loadHelpers(load);
  const variants = {};
  for (const variant of contextModule.VARIANTS) {
    const rows = manifestFor(extracted, contextModule.variantContext(variant, helpers, strictScope), `variant ${variant.name}`);
    variants[variant.name] = { setup: contextModule.variantSetup(variant), ...rows };
  }
  // The TS capability sets form_rows.rs copies (`isSchemaAware`, `supportsDriverManagement`),
  // over every manifest entry in manifest order, so the Rust copies drift-check too.
  const manifest = JSON.parse(readFileSync(DRIVER_MANIFEST, "utf8"));
  const dbTypes = manifest.drivers.map((entry) => entry.dbType);
  const capabilitySets = {
    schemaAware: dbTypes.filter((t) => helpers.isSchemaAware(t)),
    driverManagement: dbTypes.filter((t) => helpers.supportsDriverManagement(t)),
  };
  return `${JSON.stringify({ generatedBy: "scripts/gpui/connection-form-fields.mjs", capabilitySets, variants }, null, 2)}\n`;
}

async function main() {
  const args = process.argv.slice(2);
  const outIndex = args.indexOf("--out");
  const out = outIndex >= 0 ? resolve(args[outIndex + 1]) : OUTPUT;
  const text = await generate();
  if (args.includes("--check")) {
    if (!existsSync(out) || readFileSync(out, "utf8") !== text) {
      console.error(`${out} is out of date; run: TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/connection-form-fields.mjs`);
      process.exit(1);
    }
    console.log(`${out} is up to date`);
  } else {
    writeFileSync(out, text);
    console.log(`wrote ${out}`);
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((error) => {
    console.error(error.message);
    process.exit(1);
  });
}
