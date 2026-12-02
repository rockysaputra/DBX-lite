#!/usr/bin/env node
// Records how Vue's shortcut system behaves, as replayable cases for the GPUI port
// (crates/dbx-gpui/tests/shortcut_parity.rs, plan
// docs/superpowers/plans/2026-11-07-gpui-p2-8-editor-settings.md Task 2). Paths are relative to
// apps/desktop/src:
//
// - lib/editor/shortcutRegistry.ts: the 88 definitions with both platform defaults,
//   `normalizeShortcutSettings` (both platforms), `normalizeModifierOnlyShortcut`,
//   `needsTabNavigationHistoryShortcutMigration`, `formatShortcut`, `findShortcutConflict`,
//   `shortcutToCodeMirrorKey`.
// - lib/editor/keyboardShortcuts.ts: `eventToShortcut`, `eventToModifierOnlyShortcut`,
//   `matchesShortcut`, `matchesModifierOnlyShortcut`, the numpad zoom aliases, `isBrowserReloadShortcut`
//   (plain-object keyboard events, as the Vue specs pass them).
// - lib/editor/shortcutDisplay.ts: `formatShortcutDisplay`, `shortcutDisplayKeys`, `canonicalShortcutKey`.
// - lib/sql/sqlShortcutActions.ts and stores/settingsStore.ts `normalizeEditorSettings` (`sqlShortcuts`).
// - EditorSettingsDialog.vue script-local code, compiled from its verbatim text and run against
//   the real modules: the recorder (`onShortcutKeydown`), reset / clear, the search filter, the
//   conflict list, `hasBlockingShortcutConflicts`, `formatterEditorShortcutIds`, and the SQL
//   shortcut dialog (`saveSqlShortcut`, `setSqlShortcutEnabled`, `onSqlShortcutBindingKeydown`).
// - `harvest`: every call the Vue specs lib/__tests__/editor/{shortcutRegistry, keyboardShortcuts,
//   shortcutDisplay}.spec.ts and lib/__tests__/sql/sqlShortcutActions.spec.ts make into those
//   modules (spec-harvest.mjs), with the real outputs.
//
// Platforms: "MacIntel" (macOS) and "Win32" (every other platform; Vue only tests for "mac").
// Strings are English (vue-i18n + i18n/locales/en.ts).
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/shortcut-parity.mjs [--check]
import { join } from "node:path";
import { ROOT, evalSfcDeclaration, importVue, sfcDeclaration, sfcScript, sha256, writeOrCheck } from "./parity-harness.mjs";
import { installPlatform, plain, prepareHarvest, quiet, runSpecs } from "./spec-harvest.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/shortcut-parity.json");
const SCRIPT = "scripts/gpui/shortcut-parity.mjs";
const MAC = "MacIntel";
const WIN = "Win32";
const PLATFORMS = [MAC, WIN];

const setPlatform = installPlatform(MAC);
const harvest = prepareHarvest({
  "lib/editor/shortcutRegistry.ts": "all",
  "lib/editor/keyboardShortcuts.ts": "all",
  "lib/editor/shortcutDisplay.ts": "all",
  "lib/sql/sqlShortcutActions.ts": "all",
});
await harvest.loadReal();

const reg = await importVue("lib/editor/shortcutRegistry.ts");
const ks = await importVue("lib/editor/keyboardShortcuts.ts");
const disp = await importVue("lib/editor/shortcutDisplay.ts");
const sqlActions = await importVue("lib/sql/sqlShortcutActions.ts");
const { normalizeEditorSettings } = await importVue("stores/settingsStore.ts");

const withPlatform = (platform, fn) => {
  setPlatform(platform);
  try {
    return quiet(fn);
  } finally {
    setPlatform(MAC);
  }
};

async function englishT() {
  const { createI18n } = await import("vue-i18n");
  const { default: en } = await importVue("i18n/locales/en.ts");
  const i18n = createI18n({ legacy: false, locale: "en", fallbackLocale: "en", missingWarn: false, fallbackWarn: false, messages: { en } });
  return i18n.global.t;
}

// ---------------------------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------------------------
function registryFixture() {
  const defaults = Object.fromEntries(PLATFORMS.map((p) => [p, withPlatform(p, () => reg.normalizeShortcutSettings(undefined, p))]));
  const definitions = reg.SHORTCUT_DEFINITIONS.map((d) => ({
    id: d.id,
    labelKey: d.labelKey,
    scope: d.scope,
    defaultShortcut: d.defaultShortcut,
    inputKind: d.inputKind ?? null,
    mac: defaults[MAC][d.id],
    other: defaults[WIN][d.id],
  }));
  return { definitions, defaultShortcutSettings: { ...reg.DEFAULT_SHORTCUT_SETTINGS }, platformDefaults: defaults };
}

/** Normalisation cases; `changed` is the output minus `platformDefaults[platform]`. */
function normalizeFixture(platformDefaults) {
  const ids = reg.SHORTCUT_DEFINITIONS.map((d) => d.id);
  const inputs = [
    ["undefined", null],
    ["empty object", {}],
    ["mac defaults synced to this platform", { ...platformDefaults[MAC] }],
    ["windows defaults synced to this platform", { ...platformDefaults[WIN] }],
    ["legacy Meta+W closeTab", { closeTab: "Meta+W" }],
    ["custom closeTab", { closeTab: "Mod+Shift+W" }],
    ["cleared closeTab", { closeTab: "" }],
    ["legacy copyCurrentRow migration", { copyCurrentRow: "", editTableStructure: "Mod+D" }],
    ["copyCurrentRow cleared alone", { copyCurrentRow: "" }],
    ["editTableStructure Mod+D alone", { editTableStructure: "Mod+D" }],
    ["copyCurrentRow cleared, editTableStructure custom", { copyCurrentRow: "", editTableStructure: "Mod+Alt+D" }],
    ["non-string values fall back", { executeSql: 5, formatSql: null, saveSql: true, find: ["Mod+F"] }],
    ["unknown ids ignored", { notAnAction: "Mod+Q", executeSql: "Mod+Shift+Enter" }],
    ["every id cleared", Object.fromEntries(ids.map((id) => [id, ""]))],
    ["whitespace kept for keyboard shortcuts", { executeSql: " Mod+Enter " }],
    ["other platform split default kept as custom when not in the default set", { closeOtherTabs: "Mod+Alt+W" }],
    ["addNextSelectionOccurrence mac default", { addNextSelectionOccurrence: "Ctrl+G" }],
    ["addNextSelectionOccurrence other default", { addNextSelectionOccurrence: "Alt+J" }],
    ["selectAllSelectionOccurrences both defaults", { selectAllSelectionOccurrences: "Ctrl+Alt+Shift+J" }],
    ["toggleAiPanel other default", { toggleAiPanel: "Ctrl+Alt+I" }],
    ["toggleAiPanel mac default", { toggleAiPanel: "Ctrl+Mod+I" }],
    ["navigateTabHistoryBack mac default", { navigateTabHistoryBack: "Ctrl+Alt+ArrowLeft", navigateTabHistoryForward: "Ctrl+Alt+ArrowRight" }],
    ["navigateTabHistory other default", { navigateTabHistoryBack: "Mod+Alt+ArrowLeft", navigateTabHistoryForward: "Mod+Alt+ArrowRight" }],
    // Tab-history migration: explicit settings that lack the tab-history ids.
    ["tab history default free", { closeTab: "Mod+W" }],
    ["tab history default taken by a global action (mac keys)", { quickOpen: "Ctrl+Alt+ArrowLeft" }],
    ["tab history default taken by a global action (other keys)", { quickOpen: "Mod+Alt+ArrowLeft", toggleSidebar: "Mod+Alt+ArrowRight" }],
    ["tab history default taken in another scope only", { moveLineUp: "Ctrl+Alt+ArrowLeft", deleteLine: "Mod+Alt+ArrowLeft" }],
    ["tab history default taken, spelled with Cmd", { quickOpen: "Ctrl+Alt+ArrowLeft", toggleSidebar: "Alt+Ctrl+ArrowRight" }],
    ["tab history explicit back only", { navigateTabHistoryBack: "Alt+ArrowLeft", quickOpen: "Ctrl+Alt+ArrowRight" }],
    ["tab history explicitly cleared", { navigateTabHistoryBack: "", navigateTabHistoryForward: "" }],
    // Modifier-only (openDataInNewTab).
    ...["Alt", "Shift", "Mod", "Ctrl", "Meta", "Control", " Alt ", "", "  ", "X", "Alt+X", "Cmd", "Option"].map((v) => [`openDataInNewTab ${JSON.stringify(v)}`, { openDataInNewTab: v }]),
    ["openDataInNewTab non-string", { openDataInNewTab: 1 }],
    ["mixed custom", { executeSql: "Mod+R", replace: "Mod+H", find: "Mod+F", focusSearch: "Mod+Shift+P", zoomInUi: "Mod+Plus", switchToTab1: "Alt+1" }],
  ];
  const cases = [];
  for (const platform of PLATFORMS) {
    for (const [name, input] of inputs) {
      const output = withPlatform(platform, () => reg.normalizeShortcutSettings(input === null ? undefined : input, platform));
      const changed = Object.fromEntries(Object.entries(output).filter(([id, v]) => platformDefaults[platform][id] !== v));
      cases.push({ name, platform, input, changed, needsTabHistoryMigration: reg.needsTabNavigationHistoryShortcutMigration(input === null ? undefined : input) });
    }
  }
  const modifierOnly = [];
  for (const shortcut of ["Alt", "Shift", "Mod", "Ctrl", "Meta", "Control", " Control ", " Shift", "", "   ", "X", "Alt+X", "Cmd", "alt"]) {
    for (const fallback of [null, "", "Alt"]) modifierOnly.push({ shortcut, fallback, result: fallback === null ? reg.normalizeModifierOnlyShortcut(shortcut) : reg.normalizeModifierOnlyShortcut(shortcut, fallback) });
  }
  return { normalize: cases, normalizeModifierOnly: modifierOnly };
}

// ---------------------------------------------------------------------------------------------
// Formatting, display, conflicts
// ---------------------------------------------------------------------------------------------
const SHORTCUT_SAMPLES = [
  "",
  "Mod+Enter",
  "Mod+\\",
  "Shift+Mod+F",
  "Mod+Shift+F",
  "Mod+Shift+X",
  "Shift+Alt+A",
  "Alt+Shift+A",
  "Ctrl+Alt+Shift+J",
  "Shift+Ctrl+Alt+J",
  "Ctrl+Mod+G",
  "Mod+Ctrl+G",
  "Alt+Mod+W",
  "Mod+Alt+W",
  "Ctrl+Tab",
  "Shift+Mod+[",
  "Mod+=",
  "Mod+-",
  "Mod+0",
  "Mod+Plus",
  "Mod++",
  "Shift+Mod++",
  "Mod+,",
  "Mod+.",
  "Mod+/",
  "F5",
  "Shift+Mod+F12",
  "Escape",
  "Delete",
  "Backspace",
  "Tab",
  "Shift+Tab",
  "Enter",
  "Shift+Enter",
  "Alt+ArrowUp",
  "Shift+Alt+ArrowDown",
  "Ctrl+Alt+ArrowLeft",
  "Mod+Alt+ArrowRight",
  "Alt",
  "Shift",
  "Mod",
  "Ctrl",
  "Meta",
  "Control+B",
  "Cmd+B",
  "Meta+W",
  "Mod+Meta+B",
  "Space",
  "Ctrl+ ",
  "Mod+K Mod+S",
  "Mod+K  Shift+Mod+S",
  "Alt+/",
  "Mod+E",
  "a",
  "Mod+a",
  "Shift+Mod+;",
  "Shift+Alt+;",
  "Shift+Mod+1",
  "Shift+Mod+?",
];

function displayFixture() {
  const definitionShortcuts = new Set();
  for (const p of PLATFORMS) for (const v of Object.values(withPlatform(p, () => reg.normalizeShortcutSettings(undefined, p)))) definitionShortcuts.add(v);
  const shortcuts = [...new Set([...SHORTCUT_SAMPLES, ...definitionShortcuts])];
  const cases = [];
  for (const platform of PLATFORMS) {
    for (const shortcut of shortcuts) {
      cases.push({
        shortcut,
        platform,
        display: disp.formatShortcutDisplay(shortcut, platform),
        keys: disp.shortcutDisplayKeys(shortcut, platform),
        formatShortcut: reg.formatShortcut(shortcut, platform),
      });
    }
  }
  const canonical = shortcuts.map((shortcut) => ({ shortcut, canonical: disp.canonicalShortcutKey(shortcut) }));
  const codeMirror = shortcuts.filter(Boolean).map((shortcut) => ({ shortcut, codeMirrorKey: reg.shortcutToCodeMirrorKey(shortcut) }));
  return { display: cases, canonicalShortcutKey: canonical, codeMirrorKey: codeMirror };
}

function conflictFixture() {
  const cases = [];
  const scenarios = [
    ["defaults", {}],
    ["find and focusSearch share Mod+F in different scopes", { focusSearch: "Mod+F", find: "Mod+F" }],
    ["two editor actions on one key", { executeSql: "Mod+R" }],
    ["two global actions on one key", { quickOpen: "Mod+T" }],
    ["same keys spelled Cmd on mac", { quickOpen: "Cmd+T" }],
    ["same keys spelled Ctrl on windows", { quickOpen: "Ctrl+T" }],
    ["modifier order variant", { formatSql: "Mod+Shift+X" }],
    ["three-modifier order variant", { selectAllSelectionOccurrences: "Shift+Ctrl+Alt+J", uppercaseSelection: "Ctrl+Alt+Shift+J" }],
    ["grid copyCurrentRow vs editTableStructure", { editTableStructure: "Mod+D" }],
    ["grid pagination pair", { goToFirstPage: "Alt+F1", goToPreviousPage: "Alt+F1" }],
    ["sidebar pair", { copySidebarSelection: "Mod+V" }],
    ["search scope single", { cancelSearch: "Mod+F" }],
    ["case-insensitive letters", { executeSql: "Mod+r", replace: "Mod+R" }],
    ["cleared shortcuts never conflict", { executeSql: "", replace: "" }],
    ["Meta vs Mod on windows", { quickOpen: "Meta+T" }],
  ];
  const ids = reg.SHORTCUT_DEFINITIONS.map((d) => d.id);
  for (const platform of PLATFORMS) {
    for (const [name, overrides] of scenarios) {
      const shortcuts = withPlatform(platform, () => reg.normalizeShortcutSettings(overrides, platform));
      // Every id against its own current value (what the page's conflict list checks).
      const perId = Object.fromEntries(ids.map((id) => [id, reg.findShortcutConflict(id, shortcuts[id], shortcuts, platform)]).filter(([, c]) => c !== null));
      cases.push({ name, platform, overrides, conflicts: perId });
    }
  }
  // Probe single (id, shortcut) pairs against the platform defaults.
  const probes = [];
  const probeKeys = ["Mod+F", "Cmd+F", "Ctrl+F", "Mod+T", "Mod+D", "Mod+Shift+D", "Shift+Mod+D", "Mod+E", "Escape", "", "Mod+Q", "Alt", "F5", "Mod+=", "Mod+Plus"];
  for (const platform of PLATFORMS) {
    const shortcuts = withPlatform(platform, () => reg.normalizeShortcutSettings(undefined, platform));
    for (const id of ["executeSql", "find", "focusSearch", "copyCurrentRow", "viewTableDdl", "editSidebarConnection", "cancelSearch", "openDataInNewTab", "refreshData", "zoomInUi", "notAnAction"]) {
      for (const shortcut of probeKeys) probes.push({ id, shortcut, platform, conflict: reg.findShortcutConflict(id, shortcut, shortcuts, platform) });
    }
  }
  return { conflicts: cases, conflictProbes: probes };
}

// ---------------------------------------------------------------------------------------------
// Keyboard events
// ---------------------------------------------------------------------------------------------
// Physical keys: code, unshifted key, shifted key, macOS Option key (the character a US layout
// produces), Option+Shift key.
const PHYSICAL = [
  ["KeyA", "a", "A", "å", "Å"],
  ["KeyB", "b", "B", "∫", "ı"],
  ["KeyC", "c", "C", "ç", "Ç"],
  ["KeyD", "d", "D", "∂", "Î"],
  ["KeyF", "f", "F", "ƒ", "Ï"],
  ["KeyG", "g", "G", "©", "˝"],
  ["KeyJ", "j", "J", "∆", "Ô"],
  ["KeyK", "k", "K", "˚", ""],
  ["KeyN", "n", "N", "Dead", "˜"],
  ["KeyU", "u", "U", "Dead", "¨"],
  ["KeyW", "w", "W", "∑", "„"],
  ["KeyX", "x", "X", "≈", "˛"],
  ["KeyZ", "z", "Z", "Ω", "¸"],
  ["Digit0", "0", ")", "º", "‚"],
  ["Digit1", "1", "!", "¡", "⁄"],
  ["Digit9", "9", "(", "ª", "·"],
  ["Minus", "-", "_", "–", "—"],
  ["Equal", "=", "+", "≠", "±"],
  ["BracketLeft", "[", "{", "“", "”"],
  ["BracketRight", "]", "}", "‘", "’"],
  ["Backslash", "\\", "|", "«", "»"],
  ["Semicolon", ";", ":", "…", "Ú"],
  ["Quote", "'", '"', "æ", "Æ"],
  ["Comma", ",", "<", "≤", "¯"],
  ["Period", ".", ">", "≥", "˘"],
  ["Slash", "/", "?", "÷", "¿"],
  ["Backquote", "`", "~", "Dead", "`"],
  ["Space", " ", " ", " ", " "],
];
const NAMED = ["Enter", "Tab", "Escape", "Backspace", "Delete", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End", "PageUp", "PageDown", "F1", "F5", "F12", "Insert"];
const MODIFIER_SETS = [
  {},
  { metaKey: true },
  { ctrlKey: true },
  { altKey: true },
  { shiftKey: true },
  { metaKey: true, shiftKey: true },
  { ctrlKey: true, shiftKey: true },
  { metaKey: true, altKey: true },
  { ctrlKey: true, altKey: true },
  { metaKey: true, ctrlKey: true },
  { altKey: true, shiftKey: true },
  { metaKey: true, ctrlKey: true, altKey: true, shiftKey: true },
];

function physicalEvent([code, key, shifted, optionKey, optionShift], mods, platform) {
  const mac = platform === MAC;
  let k = key;
  if (mods.shiftKey) k = shifted;
  if (mods.altKey && mac) k = mods.shiftKey ? optionShift || shifted : optionKey;
  return { key: k, code, ...mods };
}

function eventList(platform) {
  const events = [];
  for (const physical of PHYSICAL) for (const mods of MODIFIER_SETS) events.push(physicalEvent(physical, mods, platform));
  for (const key of NAMED) for (const mods of MODIFIER_SETS) events.push({ key, code: key, ...mods });
  // Modifier keys pressed alone (keydown of the modifier itself reports its own flag).
  events.push({ key: "Control", code: "ControlLeft", ctrlKey: true });
  events.push({ key: "Meta", code: "MetaLeft", metaKey: true });
  events.push({ key: "Shift", code: "ShiftLeft", shiftKey: true });
  events.push({ key: "Alt", code: "AltLeft", altKey: true });
  events.push({ key: "Shift", code: "ShiftLeft", shiftKey: true, metaKey: true });
  // Numpad, IME composition, a non-Latin layout, AltGr on Windows.
  for (const mods of [{ metaKey: true }, { ctrlKey: true }, { ctrlKey: true, shiftKey: true }, { ctrlKey: true, altKey: true }, {}]) {
    events.push({ key: "+", code: "NumpadAdd", ...mods });
    events.push({ key: "-", code: "NumpadSubtract", ...mods });
    events.push({ key: "0", code: "Numpad0", ...mods });
    events.push({ key: "NumpadAdd", code: "NumpadAdd", ...mods });
    events.push({ key: "NumpadSubtract", code: "NumpadSubtract", ...mods });
    events.push({ key: "Numpad0", code: "Numpad0", ...mods });
  }
  events.push({ key: "a", code: "KeyA", metaKey: true, isComposing: true });
  events.push({ key: "Process", code: "KeyA", isComposing: true });
  events.push({ key: "ц", code: "KeyW", ctrlKey: true });
  events.push({ key: "ц", code: "KeyW", altKey: true });
  events.push({ key: "ł", code: "KeyL", ctrlKey: true, altKey: true });
  events.push({ key: "r", code: "KeyR", metaKey: true });
  events.push({ key: "R", code: "KeyR", ctrlKey: true, shiftKey: true });
  events.push({ key: "+", code: "Equal", ctrlKey: true });
  events.push({ key: "+", code: "Equal", ctrlKey: true, shiftKey: true });
  events.push({ key: "?", code: "Period", ctrlKey: true, shiftKey: true });
  events.push({ key: "Unidentified", code: "" });
  return events;
}

function eventsFixture() {
  const toShortcut = [];
  const modifierOnly = [];
  const matches = [];
  const zoom = [];
  const reload = [];
  const matchShortcuts = ["Mod+B", "Ctrl+B", "Meta+B", "Mod+Meta+B", "Shift+Mod+/", "Shift+Mod+?", "Mod+/", "Shift+Alt+C", "Alt+W", "Ctrl+G", "Alt+J", "Mod+=", "Mod+Plus", "Mod+-", "Mod+0", "Escape", "F5", "Shift+Mod+F12", "Mod+Enter", "Ctrl+Tab", "Alt+ArrowUp", "Space", "Mod+Space", "Ctrl+Alt+W", "Ctrl+Alt+L", "Mod+W", "Shift+Mod+1", "Shift+Alt+;", ""];
  const modifierOnlyShortcuts = ["Alt", "Shift", "Mod", "Ctrl", "Meta", ""];
  for (const platform of PLATFORMS) {
    const events = eventList(platform);
    for (const event of events) {
      const result = ks.eventToShortcut(event, platform);
      toShortcut.push({ event, platform, shortcut: result });
      const mod = ks.eventToModifierOnlyShortcut(event, platform);
      if (["Control", "Meta", "Shift", "Alt"].includes(event.key) || mod !== null) modifierOnly.push({ event, platform, shortcut: mod });
      // Round trip: the recorded shortcut matches the event that produced it.
      if (result) matches.push({ event, shortcut: result, platform, matches: ks.matchesShortcut(event, result, platform) });
    }
    // Cross matrix over a smaller event set.
    const crossEvents = events.filter((e) => ["KeyB", "Slash", "Period", "KeyC", "KeyW", "KeyG", "KeyJ", "Equal", "Minus", "Digit0", "Digit1", "Semicolon", "KeyL", "Escape", "F5", "F12", "Enter", "Tab", "ArrowUp", "Space", "NumpadAdd"].includes(e.code));
    // Each event against every sample shortcut on the same physical or logical key (the modifier
    // and key-fallback rules), plus the empty shortcut.
    const physicalBase = new Map(PHYSICAL.map(([code, key, shifted]) => [code, [key, shifted]]));
    const lastKey = (shortcut) => (shortcut.endsWith("++") ? "plus" : (shortcut.split("+").filter(Boolean).pop() ?? "").toLowerCase());
    for (const event of crossEvents) {
      const names = new Set([event.key.toLowerCase(), event.code.replace(/^Key/, "").toLowerCase(), ...(physicalBase.get(event.code) ?? []).map((k) => k.toLowerCase())]);
      if (event.key === "+" || event.key === "=") names.add("plus").add("=");
      if (event.key === " ") names.add("space");
      for (const shortcut of matchShortcuts.filter((s) => s === "" || names.has(lastKey(s)))) matches.push({ event, shortcut, platform, matches: ks.matchesShortcut(event, shortcut, platform) });
    }
    for (const event of events.filter((e) => ["Control", "Meta", "Shift", "Alt"].includes(e.key) || e.code === "KeyA")) {
      for (const shortcut of modifierOnlyShortcuts) modifierOnly.push({ event, platform, modifierOnlyShortcut: shortcut, matches: ks.matchesModifierOnlyShortcut(event, shortcut) });
    }
    // Zoom (numpad aliases) and browser reload; these read navigator.platform for the
    // configured-shortcut half, so the platform is set for the call.
    for (const event of events.filter((e) => /^(Numpad|Equal|Minus|Digit0)/.test(e.code) || /^Numpad/.test(e.key))) {
      zoom.push({
        event,
        platform,
        zoomIn: withPlatform(platform, () => ks.isZoomInShortcut(event)),
        zoomOut: withPlatform(platform, () => ks.isZoomOutShortcut(event)),
        reset: withPlatform(platform, () => ks.isResetZoomShortcut(event)),
      });
    }
    for (const event of events.filter((e) => ["KeyR", "F5", "F1"].includes(e.code))) reload.push({ event, platform, reload: ks.isBrowserReloadShortcut(event) });
  }
  // Configured zoom shortcuts change the non-numpad half only.
  const custom = { zoomInUi: "Mod+Shift+=", zoomOutUi: "", resetUiZoom: "Alt+0" };
  for (const platform of PLATFORMS) {
    for (const event of [
      { key: "=", code: "Equal", metaKey: true },
      { key: "+", code: "Equal", metaKey: true, shiftKey: true },
      { key: "=", code: "Equal", ctrlKey: true },
      { key: "+", code: "Equal", ctrlKey: true, shiftKey: true },
      { key: "-", code: "Minus", metaKey: true },
      { key: "-", code: "Minus", ctrlKey: true },
      { key: "0", code: "Digit0", altKey: true },
      { key: "º", code: "Digit0", altKey: true },
      { key: "0", code: "Digit0", ctrlKey: true },
      { key: "NumpadAdd", code: "NumpadAdd", ctrlKey: true },
      { key: "Numpad0", code: "Numpad0", metaKey: true },
    ]) {
      zoom.push({
        event,
        platform,
        shortcuts: custom,
        zoomIn: withPlatform(platform, () => ks.isZoomInShortcut(event, custom)),
        zoomOut: withPlatform(platform, () => ks.isZoomOutShortcut(event, custom)),
        reset: withPlatform(platform, () => ks.isResetZoomShortcut(event, custom)),
      });
    }
  }
  return { eventToShortcut: toShortcut, modifierOnly, matches, zoom, browserReload: reload };
}

// ---------------------------------------------------------------------------------------------
// SQL shortcuts
// ---------------------------------------------------------------------------------------------
const action = (id, shortcut, extra = {}) => ({ id, label: id.toUpperCase(), shortcut, sql: "SELECT * FROM ${table}", enabled: true, ...extra });

function sqlShortcutFixture() {
  const scenarios = [
    ["empty", [], {}],
    ["no conflict", [action("a", "Mod+Shift+1"), action("b", "Mod+Shift+2")], {}],
    ["duplicate pair", [action("a", "Mod+Shift+1"), action("b", "Mod+Shift+1")], {}],
    ["modifier-order duplicate", [action("a", "Mod+Shift+1"), action("b", "Shift+Mod+1")], {}],
    ["Ctrl vs Mod duplicate", [action("a", "Ctrl+Shift+1"), action("b", "Mod+Shift+1")], {}],
    ["Cmd vs Mod duplicate", [action("a", "Cmd+Shift+1"), action("b", "Mod+Shift+1")], {}],
    ["three-way duplicate", [action("a", "Alt+1"), action("b", "Alt+1"), action("c", "Alt+1")], {}],
    ["disabled duplicate ignored", [action("a", "Mod+Shift+1", { enabled: false }), action("b", "Mod+Shift+1")], {}],
    ["blank shortcut ignored", [action("a", "  "), action("b", "")], {}],
    ["editor fixed shortcut", [action("a", "Mod+Enter")], {}],
    ["global fixed shortcut", [action("a", "Mod+T")], {}],
    ["grid shortcut is not fixed", [action("a", "Mod+D")], { duplicateLine: "Mod+Alt+D" }],
    ["sidebar shortcut is not fixed", [action("a", "Shift+Mod+D")], { editTableStructure: "Mod+Alt+E" }],
    ["cleared fixed shortcut frees the key", [action("a", "Mod+Enter")], { executeSql: "" }],
    ["rebound fixed shortcut", [action("a", "Mod+Enter")], { executeSql: "Mod+R" }],
    ["platform split default", [action("a", "Ctrl+G"), action("b", "Alt+J")], {}],
    ["case-insensitive letters", [action("a", "mod+shift+k"), action("b", "Mod+Shift+K")], {}],
    ["same id twice", [action("a", "Mod+Shift+1"), action("a", "Mod+Shift+1")], {}],
    ["chord", [action("a", "Mod+K Mod+S"), action("b", "Mod+K  Mod+S")], {}],
  ];
  const conflicts = [];
  for (const platform of PLATFORMS) {
    for (const [name, actions, overrides] of scenarios) {
      const fixed = withPlatform(platform, () => reg.normalizeShortcutSettings(overrides, platform));
      conflicts.push({ name, platform, actions, fixedOverrides: overrides, conflicts: sqlActions.findSqlShortcutConflicts(actions, fixed, platform), hasConflicts: sqlActions.hasSqlShortcutConflicts(actions, fixed, platform) });
    }
  }
  const templates = [
    ["SELECT * FROM ${table}", "users"],
    ["SELECT * FROM ${table}", "  public.users  "],
    ["SELECT * FROM ${table} t JOIN ${table} u", "orders"],
    ["SELECT 1", "users"],
    ["SELECT * FROM ${TABLE}", "users"],
    ["SELECT '${table}'", "a$&b"],
    ["SELECT * FROM ${table}", ""],
    ["${table}${table}", "$1"],
  ].map(([template, table]) => ({ template, table, sql: sqlActions.resolveSqlShortcutTemplate(template, table) }));
  const enabled = [[action("a", "Alt+1"), action("b", "Alt+2", { enabled: false }), action("c", "  "), action("d", "Alt+3", { enabled: undefined }), { id: "e", label: "E", shortcut: "Alt+4", sql: "" }]].map((actions) => ({ actions: plain(actions), enabled: plain(sqlActions.enabledSqlShortcutActions(actions)) }));
  const normalize = [
    null,
    [],
    "nope",
    [action("a", " Mod+Shift+1 "), action("b", "Alt+2", { enabled: false })],
    [{ id: "", label: "x", shortcut: "Alt+1", sql: "" }, { id: "x", label: "", shortcut: "Alt+1", sql: "" }, { id: "y", label: "Y", shortcut: 5, sql: "" }, { id: "z", label: "Z", shortcut: "Alt+1", sql: null }, null, "str"],
    [{ id: "k", label: "K", shortcut: "Alt+1", sql: "SELECT 1", enabled: "no", extra: 1 }],
    [action("a", "Mod+Shift+1"), action("b", "Shift+Mod+1")],
  ].map((input) => ({ input, output: normalizeEditorSettings(input === null ? {} : { sqlShortcuts: input }).sqlShortcuts }));
  return { sqlShortcutTableToken: sqlActions.SQL_SHORTCUT_TABLE_TOKEN, sqlShortcutConflicts: conflicts, sqlShortcutTemplates: templates, enabledSqlShortcutActions: enabled, sqlShortcutNormalize: plain(normalize) };
}

// ---------------------------------------------------------------------------------------------
// EditorSettingsDialog.vue page logic (script-local code, run verbatim)
// ---------------------------------------------------------------------------------------------
const SD_PATH = "components/editor/EditorSettingsDialog.vue";
const SD_PORTED = [
  "onShortcutChange",
  "onShortcutKeydown",
  "formatShortcutPill",
  "resetShortcut",
  "clearShortcut",
  "shortcutConflicts",
  "sqlShortcutConflicts",
  "hasSqlShortcutConflicts",
  "formatterEditorShortcutIds",
  "filteredShortcutDefinitions",
  "hasShortcutConflicts",
  "shortcutsChanged",
  "sqlShortcutsChanged",
  "hasBlockingShortcutConflicts",
  "openAddSqlShortcutDialog",
  "openEditSqlShortcutDialog",
  "saveSqlShortcut",
  "setSqlShortcutEnabled",
  "deleteSqlShortcut",
  "onSqlShortcutBindingKeydown",
  "clearSqlShortcutBinding",
  "commitSqlShortcuts",
  "editableSqlShortcut",
];

const fakeComputed = (fn) => ({
  get value() {
    return fn();
  },
});
const ref = (value) => ({ value });

function sdFixture(t) {
  const script = sfcScript(SD_PATH);
  const decl = (name) => sfcDeclaration(script, name, "EditorSettingsDialog.vue");
  const evalIn = (name, scope) => evalSfcDeclaration(decl(name), name, scope, "EditorSettingsDialog.vue");
  const formatterEditorShortcutIds = evalIn("formatterEditorShortcutIds", {});
  const formatShortcutPill = evalIn("formatShortcutPill", { formatShortcutDisplay: disp.formatShortcutDisplay });

  // Recorder: onShortcutKeydown + onShortcutChange, with the global platform set per case.
  const recorder = [];
  const recordEvents = (platform) => [
    { key: "Escape", code: "Escape" },
    { key: "Control", code: "ControlLeft", ctrlKey: true },
    { key: "Meta", code: "MetaLeft", metaKey: true },
    { key: "Shift", code: "ShiftLeft", shiftKey: true },
    { key: "Alt", code: "AltLeft", altKey: true },
    { key: "a", code: "KeyA" },
    { key: "F5", code: "F5" },
    { key: "Enter", code: "Enter", metaKey: true },
    { key: "?", code: "Slash", ctrlKey: true, shiftKey: true },
    { key: platform === MAC ? "∑" : "w", code: "KeyW", altKey: true },
    { key: "a", code: "KeyA", metaKey: true, isComposing: true },
  ];
  for (const platform of PLATFORMS) {
    for (const id of ["executeSql", "openDataInNewTab", "cancelSearch"]) {
      for (const editing of [true, false]) {
        for (const event of recordEvents(platform)) {
          const scope = {
            editShortcuts: ref(withPlatform(platform, () => reg.normalizeShortcutSettings(undefined, platform))),
            editingShortcutId: ref(editing ? id : null),
            SHORTCUT_DEFINITIONS: reg.SHORTCUT_DEFINITIONS,
            eventToShortcut: ks.eventToShortcut,
            eventToModifierOnlyShortcut: ks.eventToModifierOnlyShortcut,
          };
          scope.onShortcutChange = evalIn("onShortcutChange", scope);
          const onKeydown = evalIn("onShortcutKeydown", scope);
          const before = scope.editShortcuts.value[id];
          let prevented = 0;
          withPlatform(platform, () => onKeydown(id, { ...event, preventDefault: () => prevented++, stopPropagation: () => prevented++ }));
          recorder.push({ id, platform, editing, event, before, after: scope.editShortcuts.value[id], editingAfter: scope.editingShortcutId.value, swallowed: prevented === 2 });
        }
      }
    }
  }

  // Reset one (writes definition.defaultShortcut, Ruling R3) and clear.
  const resetClear = [];
  for (const platform of PLATFORMS) {
    for (const id of ["closeOtherTabs", "addNextSelectionOccurrence", "toggleAiPanel", "navigateTabHistoryBack", "executeSql", "openDataInNewTab", "goToColumn", "notAnAction"]) {
      const scope = { editShortcuts: ref({ ...withPlatform(platform, () => reg.normalizeShortcutSettings({ [id]: "Alt+F9" }, platform)) }), SHORTCUT_DEFINITIONS: reg.SHORTCUT_DEFINITIONS };
      evalIn("resetShortcut", scope)(id);
      const afterReset = scope.editShortcuts.value[id] ?? null;
      evalIn("clearShortcut", scope)(id);
      resetClear.push({ id, platform, afterReset, afterClear: scope.editShortcuts.value[id] ?? null });
    }
  }

  // Search (`filteredShortcutDefinitions`): ids of the matching rows, in registry order.
  const search = [];
  const queries = ["", "   ", "exec", "EXECUTE", "editor", "Global", "grid", "sidebar", "search", "⌘", "ctrl", "mod+", "↵", "Enter", "f5", "—", "zoom", "tab", "copy", "row", "nomatch", " Find ", "shift"];
  for (const platform of PLATFORMS) {
    for (const [name, overrides] of [
      ["defaults", {}],
      ["executeSql cleared", { executeSql: "" }],
    ]) {
      const editShortcuts = ref(withPlatform(platform, () => reg.normalizeShortcutSettings(overrides, platform)));
      for (const query of queries) {
        const shortcutSearchQuery = ref(query);
        const pill = (s) => withPlatform(platform, () => formatShortcutPill(s));
        const list = withPlatform(platform, () => evalIn("filteredShortcutDefinitions", { computed: fakeComputed, shortcutSearchQuery, SHORTCUT_DEFINITIONS: reg.SHORTCUT_DEFINITIONS, t, formatShortcutPill: pill, editShortcuts }).value);
        search.push({ query, platform, overrides: name === "defaults" ? {} : overrides, ids: list.map((d) => d.id) });
      }
    }
  }

  // Conflict list + Apply blocker.
  const blockers = [];
  const base = (platform) => ({ shortcuts: withPlatform(platform, () => reg.normalizeShortcutSettings(undefined, platform)), sqlShortcuts: [] });
  const blockerScenarios = [
    ["untouched defaults", {}, null, []],
    ["changed, no conflict", { executeSql: "Mod+Shift+Enter" }, null, []],
    ["changed, editor conflict", { executeSql: "Mod+R" }, null, []],
    ["conflict already in base, draft untouched", { executeSql: "Mod+R" }, { executeSql: "Mod+R" }, []],
    ["conflict in base, other key changed", { executeSql: "Mod+R", quickOpen: "Mod+Shift+O" }, { executeSql: "Mod+R" }, []],
    ["sql shortcut conflict, sql draft changed", {}, null, [action("a", "Mod+Enter")]],
    ["sql shortcut no conflict, sql draft changed", {}, null, [action("a", "Mod+Shift+9")]],
  ];
  for (const platform of PLATFORMS) {
    for (const [name, draftOverrides, baseOverrides, sqlShortcuts] of blockerScenarios) {
      const editShortcuts = ref(withPlatform(platform, () => reg.normalizeShortcutSettings(draftOverrides, platform)));
      const editSqlShortcuts = ref(sqlShortcuts);
      const editEditorSettingsBase = ref({ ...base(platform), ...(baseOverrides ? { shortcuts: withPlatform(platform, () => reg.normalizeShortcutSettings(baseOverrides, platform)) } : {}) });
      const scope = { computed: fakeComputed, SHORTCUT_DEFINITIONS: reg.SHORTCUT_DEFINITIONS, findShortcutConflict: reg.findShortcutConflict, findSqlShortcutConflicts: sqlActions.findSqlShortcutConflicts, editShortcuts, editSqlShortcuts, editEditorSettingsBase };
      for (const n of ["shortcutConflicts", "sqlShortcutConflicts", "hasSqlShortcutConflicts", "hasShortcutConflicts", "shortcutsChanged", "sqlShortcutsChanged", "hasBlockingShortcutConflicts"]) scope[n] = evalIn(n, scope);
      withPlatform(platform, () => {
        blockers.push({
          name,
          platform,
          draftOverrides,
          baseOverrides: baseOverrides ?? {},
          sqlShortcuts,
          shortcutConflicts: scope.shortcutConflicts.value,
          sqlShortcutConflicts: scope.sqlShortcutConflicts.value,
          shortcutsChanged: scope.shortcutsChanged.value,
          sqlShortcutsChanged: scope.sqlShortcutsChanged.value,
          blocksApply: scope.hasBlockingShortcutConflicts.value,
        });
      });
    }
  }

  // SQL shortcut dialog ops. `uuid` is a counter; `commitSqlShortcuts` is the immediate save.
  const sqlDialog = [];
  const dialogScenarios = [
    ["add with blank label", [["openAdd"], ["form", { label: "   ", shortcut: "Alt+1", sql: "SELECT 1" }], ["save"]]],
    ["add trims label and shortcut", [["openAdd"], ["form", { label: "  Count  ", shortcut: " Mod+Shift+C ", sql: "SELECT COUNT(*) FROM ${table}" }], ["save"]]],
    ["add conflicting with a fixed shortcut", [["openAdd"], ["form", { label: "Run", shortcut: "Mod+Enter", sql: "SELECT 1" }], ["save"]]],
    ["add then duplicate", [["openAdd"], ["form", { label: "A", shortcut: "Alt+1", sql: "a" }], ["save"], ["openAdd"], ["form", { label: "B", shortcut: "Alt+1", sql: "b" }], ["save"]]],
    ["edit keeps disabled state", [["seed", [action("s1", "Alt+1", { enabled: false })]], ["openEdit", "s1"], ["form", { label: "S1x", shortcut: "Alt+2", sql: "x" }], ["save"]]],
    ["enable into a conflict", [["seed", [action("s1", "Alt+1"), action("s2", "Alt+1", { enabled: false })]], ["enable", "s2", true]]],
    ["disable then enable", [["seed", [action("s1", "Alt+1")]], ["enable", "s1", false], ["enable", "s1", true]]],
    ["enable unknown id", [["seed", [action("s1", "Alt+1")]], ["enable", "nope", true]]],
    ["delete", [["seed", [action("s1", "Alt+1"), action("s2", "Alt+2")]], ["delete", "s1"]]],
    ["binding recorder", [["openAdd"], ["bindingKeydown", "new", true, { key: "k", code: "KeyK", metaKey: true, shiftKey: true }], ["bindingKeydown", "new", true, { key: "Escape", code: "Escape" }], ["bindingKeydown", "new", false, { key: "j", code: "KeyJ", metaKey: true }], ["bindingKeydown", "new", true, { key: "Shift", code: "ShiftLeft", shiftKey: true }], ["clearBinding"]]],
  ];
  for (const platform of PLATFORMS) {
    for (const [name, ops] of dialogScenarios) {
      let uuidCounter = 0;
      const toasts = [];
      const commits = [];
      const scope = {
        t,
        uuid: () => `uuid-${++uuidCounter}`,
        toast: (message, ms) => toasts.push({ message, ms }),
        SQL_SHORTCUT_TABLE_TOKEN: sqlActions.SQL_SHORTCUT_TABLE_TOKEN,
        sqlShortcutsHaveConflicts: sqlActions.hasSqlShortcutConflicts,
        eventToShortcut: ks.eventToShortcut,
        editShortcuts: ref(withPlatform(platform, () => reg.normalizeShortcutSettings(undefined, platform))),
        editSqlShortcuts: ref([]),
        sqlShortcutDialogOpen: ref(false),
        sqlShortcutEditingId: ref(null),
        sqlShortcutForm: ref({ label: "", shortcut: "", sql: "" }),
        sqlShortcutFormLabelError: ref(""),
        editingSqlShortcutInputId: ref(null),
        commitSqlShortcuts: () => commits.push(JSON.parse(JSON.stringify(scope.editSqlShortcuts.value))),
      };
      const fns = Object.fromEntries(["openAddSqlShortcutDialog", "openEditSqlShortcutDialog", "saveSqlShortcut", "setSqlShortcutEnabled", "deleteSqlShortcut", "onSqlShortcutBindingKeydown", "clearSqlShortcutBinding"].map((n) => [n, evalIn(n, scope)]));
      const steps = [];
      for (const [op, ...args] of ops) {
        withPlatform(platform, () => {
          if (op === "seed") scope.editSqlShortcuts.value = JSON.parse(JSON.stringify(args[0]));
          else if (op === "form") scope.sqlShortcutForm.value = { ...args[0] };
          else if (op === "openAdd") fns.openAddSqlShortcutDialog();
          else if (op === "openEdit") fns.openEditSqlShortcutDialog(scope.editSqlShortcuts.value.find((a) => a.id === args[0]));
          else if (op === "save") fns.saveSqlShortcut();
          else if (op === "enable") fns.setSqlShortcutEnabled(args[0], args[1]);
          else if (op === "delete") fns.deleteSqlShortcut(args[0]);
          else if (op === "clearBinding") fns.clearSqlShortcutBinding();
          else if (op === "bindingKeydown") {
            scope.editingSqlShortcutInputId.value = args[1] ? args[0] : null;
            fns.onSqlShortcutBindingKeydown(args[0], { ...args[2], preventDefault() {}, stopPropagation() {} });
          } else throw new Error(`unknown op ${op}`);
        });
        steps.push({
          op,
          args: plain(args),
          sqlShortcuts: plain(scope.editSqlShortcuts.value),
          dialogOpen: scope.sqlShortcutDialogOpen.value,
          editingId: scope.sqlShortcutEditingId.value,
          form: plain(scope.sqlShortcutForm.value),
          labelError: scope.sqlShortcutFormLabelError.value,
          recordingInputId: scope.editingSqlShortcutInputId.value,
          toasts: toasts.splice(0),
          commits: commits.splice(0),
        });
      }
      sqlDialog.push({ name, platform, steps });
    }
  }

  return {
    formatterEditorShortcutIds,
    page: { recorder, resetClear, search, blockers, sqlDialog },
    sfcSourceHashes: Object.fromEntries(SD_PORTED.map((name) => [`EditorSettingsDialog.vue#${name}`, sha256(decl(name))])),
  };
}

// ---------------------------------------------------------------------------------------------
// Spec harvest
// ---------------------------------------------------------------------------------------------
const SPECS = ["lib/__tests__/editor/shortcutRegistry.spec.ts", "lib/__tests__/editor/keyboardShortcuts.spec.ts", "lib/__tests__/editor/shortcutDisplay.spec.ts", "lib/__tests__/sql/sqlShortcutActions.spec.ts"];

export async function buildFixture() {
  setPlatform(MAC);
  const harvested = await runSpecs(SPECS, { before: () => setPlatform(MAC) });
  const t = await englishT();
  const registry = registryFixture();
  return {
    generatedBy: SCRIPT,
    platforms: { mac: MAC, other: WIN },
    ...registry,
    ...normalizeFixture(registry.platformDefaults),
    ...displayFixture(),
    ...conflictFixture(),
    ...eventsFixture(),
    ...sqlShortcutFixture(),
    ...sdFixture(t),
    harvest: harvested,
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("shortcut-parity.mjs");
if (isMain) writeOrCheck(OUTPUT, await buildFixture(), SCRIPT);
