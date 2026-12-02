#!/usr/bin/env node
// Exports the Vue settings defaults to crates/dbx-gpui/settings-defaults.json so the
// Rust side cannot drift from apps/desktop/src/stores/settingsStore.ts.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/export-settings-defaults.mjs [--check]
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
export const OUTPUT = join(root, "crates/dbx-gpui/settings-defaults.json");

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

/** Paths (dotted, arrays as [i]) where two JSON values differ. */
export function diffPaths(a, b, path = "") {
  if (JSON.stringify(a) === JSON.stringify(b)) return [];
  const isObj = (v) => v && typeof v === "object";
  if (!isObj(a) || !isObj(b) || Array.isArray(a) !== Array.isArray(b)) return [path || "(root)"];
  const keys = Array.isArray(a) ? [...Array(Math.max(a.length, b.length)).keys()] : [...new Set([...Object.keys(a), ...Object.keys(b)])].sort();
  return keys.flatMap((k) => diffPaths(a?.[k], b?.[k], Array.isArray(a) ? `${path}[${k}]` : path ? `${path}.${k}` : k));
}

export async function buildSnapshot() {
  const store = await import(pathToFileURL(join(root, "apps/desktop/src/stores/settingsStore.ts")).href);
  const registry = await import(pathToFileURL(join(root, "apps/desktop/src/lib/editor/shortcutRegistry.ts")).href);
  const { DEFAULT_EDITOR_SETTINGS, DEFAULT_DESKTOP_SETTINGS, DEFAULT_TOOLBAR_ITEMS } = store;
  // `shortcuts` is platform dependent (Mod/Ctrl/Alt defaults differ on macOS), and Node's
  // navigator.platform is not "Mac...", so it cannot live in the platform-free editor snapshot.
  const { shortcuts: _platformShortcuts, ...editorSettings } = DEFAULT_EDITOR_SETTINGS;
  const mac = registry.normalizeShortcutSettings(undefined, "MacIntel");
  const other = registry.normalizeShortcutSettings(undefined, "Win32");
  const shortcutDefinitions = registry.SHORTCUT_DEFINITIONS.map((d) => ({
    id: d.id,
    scope: d.scope,
    ...(d.inputKind ? { inputKind: d.inputKind } : {}),
    defaultShortcut: d.defaultShortcut,
    mac: mac[d.id],
    other: other[d.id],
  }));
  return sortKeys({ editorSettings, desktopSettings: DEFAULT_DESKTOP_SETTINGS, toolbarItems: DEFAULT_TOOLBAR_ITEMS, shortcutDefinitions });
}

const isMain = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const snapshot = await buildSnapshot();
  const text = JSON.stringify(snapshot, null, 2) + "\n";
  if (process.argv.includes("--check")) {
    const current = existsSync(OUTPUT) ? JSON.parse(readFileSync(OUTPUT, "utf8")) : null;
    const paths = diffPaths(current, snapshot);
    if (paths.length) {
      console.error(`settings-defaults.json is stale; differing paths:\n  ${paths.join("\n  ")}`);
      console.error("Regenerate: TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/export-settings-defaults.mjs");
      process.exit(1);
    }
    console.log("settings-defaults.json is up to date");
  } else {
    writeFileSync(OUTPUT, text);
    console.log(`wrote ${OUTPUT}`);
  }
}
