#!/usr/bin/env node
// Records the Vue SQL editor themes (lib/editor/editorThemes.ts) as data for the GPUI editor
// (crates/dbx-gpui/src/editor/themes.rs, replayed by crates/dbx-gpui/tests/editor_themes.rs).
//
// Every theme comes from the real extension `loadEditorTheme` returns (the @uiw/@codemirror theme
// packages and DBX's IDE and custom theme builders). The extension is walked:
// - for every `HighlightStyle` the colour, font style and weight it gives to each lezer tag that
//   `@codemirror/lang-sql` emits (`HighlightStyle.style([tag])` -> the style module's CSS rules);
// - for every `EditorView.theme` spec the editor chrome: background, foreground, caret, selection,
//   active line, gutter, matching-selection and search-match colours.
// Colours are recorded as the CSS strings the themes use; the Rust side parses them. A chrome
// colour the theme leaves unset is `null`: CodeMirror's base theme applies there, which the Rust
// side supplies (themes.rs `base_theme_fallback`).
//
// Also recorded: `resolveEditorTheme` ("Follow app theme") for every theme x palette x appearance,
// `editorThemeAppearanceFor`, `editorDiagnosticColors`, `EDITOR_THEMES`, the custom theme builder
// for sample colours, and `SQL_VARIABLE_SYNTAX_DATABASE_TYPES` (the settings select's list).
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/editor-themes.mjs [--check]
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { tags } from "@lezer/highlight";
import { readCurrent } from "./check-source.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
export const OUTPUT = join(root, "crates/dbx-gpui/tests/fixtures/editor-themes.json");

const load = (path) => import(pathToFileURL(join(root, "apps/desktop/src", path)).href);

/**
 * The lezer tags `@codemirror/lang-sql` emits (its `styleTags`), by the name the fixture uses.
 * Comments are recorded as `lineComment` (lang-sql tags `--` comments so; `blockComment` resolves
 * the same way in every DBX theme).
 */
function sqlTags(builtinTag) {
  return {
    keyword: tags.keyword,
    string: tags.string,
    number: tags.number,
    comment: tags.lineComment,
    operator: tags.operator,
    typeName: tags.typeName,
    function: tags.function(tags.variableName),
    name: tags.name,
    propertyName: tags.propertyName,
    punctuation: tags.punctuation,
    bool: tags.bool,
    null: tags.null,
    builtin: builtinTag,
    specialName: tags.special(tags.name),
    quotedIdentifier: tags.special(tags.string),
  };
}

/** `selector {a: b; c: d}` rules of a StyleModule as `[selector, {prop: value}]`. */
function parseRules(module) {
  const out = [];
  for (const rule of module.rules ?? []) {
    const open = rule.indexOf("{");
    if (open < 0 || rule.startsWith("@")) continue;
    const selector = rule.slice(0, open).trim();
    const body = rule.slice(open + 1, rule.lastIndexOf("}"));
    const decls = {};
    for (const part of body.split(";")) {
      const colon = part.indexOf(":");
      if (colon < 0) continue;
      decls[part.slice(0, colon).trim()] = part
        .slice(colon + 1)
        .replace(/\s*!important\s*$/, "")
        .trim();
    }
    out.push([selector, decls]);
  }
  return out;
}

const isHighlightStyle = (v) => v && typeof v === "object" && Array.isArray(v.specs) && typeof v.style === "function";
const isStyleModule = (v) => v && typeof v === "object" && Array.isArray(v.rules) && typeof v.getRules === "function";

/** Walks an extension tree: highlight styles, theme class prefixes and style modules. */
function walk(ext, found = { highlightStyles: [], prefixes: [], modules: [] }) {
  if (!ext) return found;
  if (Array.isArray(ext)) {
    for (const e of ext) walk(e, found);
    return found;
  }
  if (typeof ext !== "object") return found;
  if ("inner" in ext && "prec" in ext) return walk(ext.inner, found);
  if ("facet" in ext && "value" in ext) {
    const v = ext.value;
    if (isHighlightStyle(v)) found.highlightStyles.push(v);
    else if (isStyleModule(v)) found.modules.push(v);
    else if (typeof v === "string" && ext.facet && ext.dependencies !== undefined) found.prefixes.push(v);
    return found;
  }
  if ("extension" in ext) return walk(ext.extension, found);
  return found;
}

/** Chrome rules of the theme spec: `[selector without the theme class, decls]`. */
function chromeRules(found) {
  const out = [];
  for (const module of found.modules) {
    for (const [selector, decls] of parseRules(module)) {
      for (const prefix of found.prefixes) {
        const cls = `.${prefix}`;
        if (!selector.includes(cls)) continue;
        // Each comma part is scoped separately; keep the parts that carry this theme's class.
        for (const part of selector.split(",")) {
          const p = part.trim();
          if (!p.includes(cls)) continue;
          out.push([p.replace(cls, "&"), decls]);
        }
      }
    }
  }
  return out;
}

function firstDecl(rules, test, prop) {
  for (const [selector, decls] of rules) {
    if (test(selector) && decls[prop] !== undefined) return decls[prop];
  }
  return null;
}

/** `rgb(148 163 184 / 38%)`, the `.cm-trimmedSelection` fallback in `buildEditorFontThemeRules`. */
const SELECTION_FALLBACK = "rgb(148 163 184 / 38%)";

function chrome(found) {
  const rules = chromeRules(found);
  const is = (s) => (selector) => selector === s;
  const has = (s) => (selector) => selector.includes(s);
  const background = firstDecl(rules, is("&"), "background-color") ?? firstDecl(rules, is("&"), "background") ?? firstDecl(rules, is("& .cm-scroller"), "background-color");
  return {
    background,
    foreground: firstDecl(rules, is("&"), "color"),
    caret: firstDecl(rules, is("& .cm-content"), "caret-color") ?? firstDecl(rules, has(".cm-cursor"), "border-left-color"),
    // The query editor hides CodeMirror's selection layer and paints `.cm-trimmedSelection`
    // with `var(--dbx-editor-selection-background, rgb(148 163 184 / 38%))`.
    selection: firstDecl(rules, is("&"), "--dbx-editor-selection-background") ?? SELECTION_FALLBACK,
    activeLine: firstDecl(rules, is("& .cm-activeLine"), "background-color"),
    gutterBackground: firstDecl(rules, is("& .cm-gutters"), "background-color"),
    gutterForeground: firstDecl(rules, is("& .cm-gutters"), "color"),
    gutterActiveForeground: firstDecl(rules, is("& .cm-activeLineGutter"), "color"),
    selectionMatch: firstDecl(rules, is("& .cm-selectionMatch"), "background-color"),
    searchMatch: firstDecl(rules, is("& .cm-searchMatch"), "background-color"),
    table: firstDecl(rules, is("&"), "--dbx-sql-table-color"),
  };
}

function tokenStyles(found, sqlTagMap) {
  const out = {};
  for (const [name, tag] of Object.entries(sqlTagMap)) {
    let style = null;
    for (const hs of found.highlightStyles) {
      const classes = hs.style([tag]);
      if (!classes) continue;
      const rules = parseRules(hs.module);
      const merged = {};
      for (const cls of classes.split(" ")) {
        for (const [selector, decls] of rules) {
          if (selector === `.${cls}`) Object.assign(merged, decls);
        }
      }
      style = {
        color: merged.color ?? null,
        fontStyle: merged["font-style"] ?? null,
        fontWeight: merged["font-weight"] ?? null,
      };
    }
    out[name] = style;
  }
  return out;
}

function record(ext, sqlTagMap) {
  const found = walk(ext);
  if (found.highlightStyles.length === 0) throw new Error("theme has no HighlightStyle");
  return { chrome: chrome(found), tokens: tokenStyles(found, sqlTagMap) };
}

/** Sample colours for the custom theme builder (`createCustomTheme`). */
const CUSTOM_CASES = [
  ["no colours (dark)", undefined, "dark"],
  ["no colours (light)", undefined, "light"],
  ["defaults (dark)", "defaults", "dark"],
  ["defaults (light)", "defaults", "light"],
  [
    "every key",
    {
      keyword: "#111111",
      field: "#222222",
      function: "#333333",
      string: "#444444",
      number: "#555555",
      comment: "#666666",
      table: "#777777",
      operator: "#888888",
      type: "#999999",
      builtin: "#aaaaaa",
      background: "#0b0b0b",
      foreground: "#fefefe",
    },
    "dark",
  ],
  ["field without table", { keyword: "#c678dd", field: "#e06c75", table: "" }, "light"],
  ["background only", { background: "#ffffff" }, "light"],
];

export async function buildFixture() {
  const themes = await load("lib/editor/editorThemes.ts");
  const store = await load("stores/settingsStore.ts");
  const appTheme = await load("lib/app/appTheme.ts");
  const variableSyntax = await load("lib/sql/sqlVariableSyntax.ts");
  const sqlTagMap = sqlTags(themes.SQL_BUILTIN_HIGHLIGHT_TAG);

  const concrete = store.EDITOR_THEMES.map((t) => t.value).filter((v) => v !== "app" && v !== "custom");
  const recorded = {};
  for (const value of concrete) {
    recorded[value] = { dark: store.EDITOR_THEMES.find((t) => t.value === value).dark, ...record(await themes.loadEditorTheme(value, "dark"), sqlTagMap) };
  }

  const custom = [];
  for (const [name, colors, appearance] of CUSTOM_CASES) {
    const input = colors === "defaults" ? { ...store.DEFAULT_CUSTOM_THEME_COLORS } : colors;
    custom.push({ name, colors: input ?? null, appearance, ...record(await themes.loadEditorTheme("custom", appearance, input), sqlTagMap) });
  }

  const palettes = appTheme.APP_THEME_PALETTES.map((p) => p.value);
  const resolveCases = [];
  for (const theme of store.EDITOR_THEMES.map((t) => t.value)) {
    for (const palette of palettes) {
      for (const appearance of ["light", "dark"]) {
        resolveCases.push({ theme, palette, appearance, resolved: themes.resolveEditorTheme(theme, appearance, palette) });
      }
    }
  }

  const appearanceCases = [];
  for (const palette of palettes) {
    for (const appearance of ["light", "dark"]) {
      for (const background of [null, "#000000", "#ffffff", "#333333", "#7a7a7a"]) {
        const customUi = background ? { ...appTheme.DEFAULT_APP_CUSTOM_UI_COLORS, background } : undefined;
        appearanceCases.push({ palette, appearance, background, result: themes.editorThemeAppearanceFor(appearance, palette, customUi) });
      }
    }
  }

  return {
    generatedBy: "scripts/gpui/editor-themes.mjs",
    editorThemes: store.EDITOR_THEMES,
    defaultCustomThemeColors: store.DEFAULT_CUSTOM_THEME_COLORS,
    defaultCustomThemeDdlColors: store.DEFAULT_CUSTOM_THEME_DDL_COLORS,
    sqlVariableSyntaxDatabaseTypes: variableSyntax.SQL_VARIABLE_SYNTAX_DATABASE_TYPES,
    sqlVariableSyntaxKeys: variableSyntax.SQL_VARIABLE_SYNTAX_KEYS,
    sqlVariableSyntaxTokens: variableSyntax.SQL_VARIABLE_SYNTAX_TOKENS,
    diagnosticColors: { light: themes.editorDiagnosticColors("light"), dark: themes.editorDiagnosticColors("dark") },
    tags: Object.keys(sqlTagMap),
    themes: recorded,
    custom,
    resolve: resolveCases,
    appearanceFor: appearanceCases,
  };
}

const isMain = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const text = JSON.stringify(await buildFixture(), null, 2) + "\n";
  if (process.argv.includes("--check")) {
    const current = readCurrent(OUTPUT);
    if (current !== text) {
      console.error("editor-themes.json is stale or missing.");
      console.error("Regenerate: TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/editor-themes.mjs");
      process.exit(1);
    }
    console.log("editor-themes.json is up to date");
  } else {
    writeFileSync(OUTPUT, text);
    console.log(`wrote ${OUTPUT}`);
  }
}
