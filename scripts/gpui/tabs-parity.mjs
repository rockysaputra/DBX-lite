#!/usr/bin/env node
// Records how Vue's pure tab, history, SQL Library and SQL-file modules behave, as replayable
// cases for the GPUI port (crates/dbx-gpui/tests/tabs_parity.rs, plan
// docs/superpowers/plans/2026-11-07-gpui-p2-7-tabs-history-library.md). Per that plan's Ruling R3
// only importable `lib/` modules are covered (paths relative to apps/desktop/src):
//
// - lib/tabs/tabPresentation.ts (titles, tooltips, mode labels, icons, colour wash, dirty style),
//   with the connection and settings stores replaced by stand-ins (parity-harness.mjs
//   `stubModules`), lib/tabs/tabCloseActions.ts, and `Intl.Collator` title-sort results.
// - lib/tabs/{tabMenu, tabNavigationHistory, tabSwitcher, tabSwitcherKeyboard}.ts.
// - lib/app/openTabsPersistence.ts and lib/tabs/tabUiState.ts.
// - lib/tabs/queryResultSize.ts and lib/tabs/tabResultCache.ts (`selectResultCachePruneKeys`,
//   `tabResultCacheKey`, `encodeTabResultSnapshot` bytes).
// - lib/history/*.ts and stores/settingsStore.ts `transitionRightSidebarPanels` /
//   `enforceRightSidebarPanelExclusivity` (exported functions; the module loads without a store).
// - lib/savedSql/*.ts and lib/sqlFile/sqlFileFolders.ts (over an in-memory localStorage).
//
// Strings are translated with the English locale (vue-i18n + i18n/locales/en.ts). Clock: TZ=UTC.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/tabs-parity.mjs [--check]
import { join } from "node:path";
import { ROOT, fixedClock, importVue, installLocalStorage, strict, stubModules, writeOrCheck } from "./parity-harness.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/tabs-parity.json");

process.env.TZ = "UTC";
const NOW_ISO = "2026-11-07T08:09:10Z";
fixedClock(NOW_ISO);
const NOW = Date.parse(NOW_ISO);
const storage = installLocalStorage();

stubModules({
  "stores/connectionStore.ts": { names: ["useConnectionStore"], keep: true },
  "stores/settingsStore.ts": { names: ["useSettingsStore"], keep: true },
});

const CONNECTIONS = {
  "c-pg": { id: "c-pg", name: "PG Prod", db_type: "postgres", database: "app", color: "#ff0000", read_only: true },
  "c-my": { id: "c-my", name: "MySQL Dev", db_type: "mysql", database: "shop", color: "" },
  "c-rgb": { id: "c-rgb", name: "Tinted", db_type: "sqlite", database: "", color: "rgb(10, 20, 30)" },
  "c-redis": { id: "c-redis", name: "Cache", db_type: "redis", database: "0" },
  "c-jdbc-service": { id: "c-jdbc-service", name: "Ora JDBC", db_type: "jdbc", connection_string: "jdbc:oracle:thin:@//db.example.com:1521/ORCLPDB", driver_label: "Oracle" },
  "c-jdbc-sid": { id: "c-jdbc-sid", name: "Ora SID", db_type: "jdbc", connection_string: "jdbc:oracle:thin:@db.example.com:1521:XE" },
  "c-jdbc-path": { id: "c-jdbc-path", name: "PG JDBC", db_type: "jdbc", connection_string: "jdbc:postgresql://h:5432/warehouse?ssl=true" },
  "c-jdbc-label": { id: "c-jdbc-label", name: "Odd JDBC", db_type: "jdbc", connection_string: "", driver_label: "Custom" },
  "c-jdbc-bare": { id: "c-jdbc-bare", name: "Bare JDBC", db_type: "jdbc" },
  "c-preview": { id: "c-preview", name: "[Preview] Sample", db_type: "sqlite" },
  "c-kafka": { id: "c-kafka", name: "Kafka", db_type: "mq", driver_profile: "kafka" },
  "c-rabbit": { id: "c-rabbit", name: "Rabbit", db_type: "mq", external_config: { systemKind: "rabbitmq" } },
  "c-mq": { id: "c-mq", name: "MQ", db_type: "mq" },
  "c-dyn": { id: "c-dyn", name: "Dynamo", db_type: "dynamodb", driver_profile: "dynamodb" },
  "c-crdb": { id: "c-crdb", name: "Cockroach", db_type: "postgres", driver_profile: "cockroachdb" },
  "c-sqlite-file": { id: "c-sqlite-file", name: "File", db_type: "sqlite", database: "/tmp/app.db", host: "/tmp/app.db" },
};
const SIDEBAR_LAYOUT = {
  groups: [
    { id: "g-team", name: "Team", collapsed: false },
    { id: "g-backend", name: "Backend", collapsed: false },
  ],
  order: [
    { type: "group", id: "g-team", children: [{ type: "group", id: "g-backend", connectionIds: ["c-my"] }, { type: "connection", id: "c-pg" }] },
    { type: "connection", id: "c-redis" },
  ],
};
const editorSettings = { compactTabTitle: false };
globalThis.__parity.handlers["stores/connectionStore.ts"] = { useConnectionStore: () => strict({ getConfig: (id) => CONNECTIONS[id], sidebarLayout: SIDEBAR_LAYOUT }, "connectionStore stand-in") };
globalThis.__parity.handlers["stores/settingsStore.ts"] = { useSettingsStore: () => strict({ editorSettings }, "settingsStore stand-in") };

const clone = (value) => (value === undefined ? null : JSON.parse(JSON.stringify(value)));
const u = (v) => (v === null ? undefined : v);

async function englishT() {
  const { createI18n } = await import("vue-i18n");
  const { default: en } = await importVue("i18n/locales/en.ts");
  const i18n = createI18n({ legacy: false, locale: "en", fallbackLocale: "en", missingWarn: false, fallbackWarn: false, messages: { en } });
  return i18n.global.t;
}

// ---------------------------------------------------------------------------------------------
// Task 1: presentation, close actions, title collation (Task 4)
// ---------------------------------------------------------------------------------------------
const base = (id, extra) => ({ id, title: "", connectionId: "c-pg", database: "app", sql: "", mode: "query", ...extra });
const TABS = [
  base("q-plain", {}),
  base("q-plain-nodb", { database: "" }),
  base("q-custom", { title: "Monthly report", customTitle: true }),
  base("q-custom-blank", { title: "   ", customTitle: true }),
  base("q-saved", { title: "report.sql", savedSqlId: "s1" }),
  base("q-object", { title: "v_orders", objectSource: { objectType: "VIEW", name: "v_orders" } }),
  base("q-proc", { title: "sp_x", objectSource: { objectType: "PROCEDURE", name: "sp_x" } }),
  base("q-external", { title: "a.sql", externalSqlPath: "/work/a.sql", customTitle: true }),
  base("q-external-missing", { title: "b.sql", externalSqlPath: "/work/b.sql", externalSqlFileMissing: true, customTitle: true }),
  base("q-mysql", { connectionId: "c-my", database: "shop" }),
  base("q-group-none", { connectionId: "c-rgb", database: "" }),
  base("q-missing-conn", { connectionId: "missing", database: "x" }),
  base("q-redis", { connectionId: "c-redis", database: "3" }),
  base("q-redis-nodb", { connectionId: "c-redis", database: "" }),
  base("q-jdbc-service", { connectionId: "c-jdbc-service", database: "" }),
  base("q-jdbc-sid", { connectionId: "c-jdbc-sid", database: "" }),
  base("q-jdbc-path", { connectionId: "c-jdbc-path", database: "" }),
  base("q-jdbc-label", { connectionId: "c-jdbc-label", database: "" }),
  base("q-jdbc-bare", { connectionId: "c-jdbc-bare", database: "" }),
  base("q-jdbc-db", { connectionId: "c-jdbc-path", database: "explicit" }),
  base("q-preview", { connectionId: "c-preview", title: "Preview title" }),
  base("d-same-schema", { mode: "data", title: "users", tableMeta: { tableName: "users", schema: "app", columns: [], primaryKeys: [] } }),
  base("d-schema", { mode: "data", title: "users", tableMeta: { tableName: "users", schema: "public", columns: [], primaryKeys: [] }, tableComment: "  Registered   users of the shop  " }),
  base("d-noschema", { mode: "data", title: "users", tableMeta: { tableName: "users", columns: [], primaryKeys: [] }, tableComment: "x".repeat(60) }),
  base("d-nometa", { mode: "data", title: "public.users" }),
  base("d-view", { mode: "data", title: "v", tableMeta: { tableName: "v", schema: "public", tableType: "view", columns: [], primaryKeys: [] } }),
  base("d-mview", { mode: "data", title: "mv", tableMeta: { tableName: "mv", schema: "public", tableType: "MATERIALIZED_VIEW", columns: [], primaryKeys: [] } }),
  base("d-dynamo", { mode: "data", connectionId: "c-dyn", database: "", title: "orders", tableMeta: { tableName: "orders", columns: [], primaryKeys: [] } }),
  base("d-redis", { mode: "data", connectionId: "c-redis", database: "1", title: "k", tableMeta: { tableName: "k", columns: [], primaryKeys: [] } }),
  base("d-comment-emoji", { mode: "data", title: "t", tableMeta: { tableName: "t", columns: [], primaryKeys: [] }, tableComment: "😀".repeat(55) }),
  base("mongo", { mode: "mongo", sql: "orders", title: "orders" }),
  base("mongo-empty", { mode: "mongo", sql: "", title: "orders" }),
  base("gridfs", { mode: "mongo-gridfs", title: "fs" }),
  base("bucket-name", { mode: "mongo-bucket", title: "db.photos", mongoBucket: { bucketName: "photos" } }),
  base("bucket-sql", { mode: "mongo-bucket", title: "db.x", sql: "files" }),
  base("bucket-title", { mode: "mongo-bucket", title: "db.avatars" }),
  base("vector", { mode: "vector", sql: "embeddings", title: "embeddings" }),
  base("hbase", { mode: "hbase", sql: "t1", title: "t1" }),
  base("redis-mode", { mode: "redis", connectionId: "c-redis", database: "2", title: "keys" }),
  base("redis-mode-pg", { mode: "redis", title: "keys" }),
  base("etcd", { mode: "etcd", title: "etcd" }),
  base("etcd-dashboard", { mode: "etcd-dashboard", title: "d" }),
  base("etcd-acl", { mode: "etcd-access-control", title: "a" }),
  base("nacos-acl", { mode: "nacos-access-control", title: "a" }),
  base("zookeeper", { mode: "zookeeper", title: "z" }),
  base("consul", { mode: "consul", title: "c" }),
  base("consul-overview", { mode: "consul-overview", title: "c" }),
  base("mqtt", { mode: "mqtt", title: "m" }),
  base("dolt-branch", { mode: "dolt-version-control", title: "v", workspaceBranch: " main " }),
  base("dolt", { mode: "dolt-version-control", title: "v" }),
  base("databases", { mode: "databases", title: "dbs" }),
  base("objects", { mode: "objects", title: "o", objectBrowser: { schema: "public" } }),
  base("objects-catalog", { mode: "objects", title: "o", catalog: "hive", objectBrowser: {} }),
  base("objects-plain", { mode: "objects", title: "o" }),
  base("objects-events", { mode: "objects", title: "e", objectBrowser: { initialObjectFilter: "events" } }),
  base("objects-event-name", { mode: "objects", title: "e", objectBrowser: { eventName: "ev_nightly" } }),
  base("users", { mode: "users", title: "u" }),
  base("structure", { mode: "structure", title: "users (structure)", structureTableName: "users" }),
  base("nacos", { mode: "nacos", title: "Nacos" }),
  base("mq", { mode: "mq", connectionId: "c-kafka", title: "Kafka" }),
  base("mq-rabbit", { mode: "mq", connectionId: "c-rabbit", title: "Rabbit" }),
  base("mq-plain", { mode: "mq", connectionId: "c-mq", title: "MQ" }),
  base("unknown-mode", { mode: "something-new", title: "Fallback title" }),
  base("ext-missing-data", { mode: "data", title: "t", externalSqlFileMissing: true, tableMeta: { tableName: "t", columns: [], primaryKeys: [] } }),
  base("obj-trigger", { title: "trg", objectSource: { objectType: "TRIGGER" } }),
  base("obj-event", { title: "ev", objectSource: { objectType: "EVENT" } }),
  base("obj-sequence", { title: "seq", objectSource: { objectType: "SEQUENCE" } }),
  base("obj-synonym", { title: "syn", objectSource: { objectType: "SYNONYM" } }),
  base("obj-package", { title: "pkg", objectSource: { objectType: "PACKAGE" } }),
  base("obj-package-body", { title: "pkgb", objectSource: { objectType: "PACKAGE_BODY" } }),
  base("obj-type", { title: "ty", objectSource: { objectType: "TYPE" } }),
  base("obj-type-body", { title: "tyb", objectSource: { objectType: "TYPE_BODY" } }),
  base("obj-function", { title: "fn", objectSource: { objectType: "FUNCTION" } }),
  base("obj-mview", { title: "mv", objectSource: { objectType: "MATERIALIZED_VIEW" } }),
  base("obj-job", { title: "job", objectSource: { objectType: "JOB" } }),
  base("q-crdb", { connectionId: "c-crdb", database: "" }),
];

async function presentationFixture(t) {
  const tp = await importVue("lib/tabs/tabPresentation.ts");
  const close = await importVue("lib/tabs/tabCloseActions.ts");
  const displayTitle = [];
  for (const tab of TABS)
    for (const compact of [false, true]) {
      editorSettings.compactTabTitle = compact;
      displayTitle.push({ tabId: tab.id, compact, title: tp.tabDisplayTitle(tab, t) });
    }
  editorSettings.compactTabTitle = false;
  const perTab = TABS.map((tab) => ({
    tabId: tab.id,
    tooltipLines: tp.tabTooltipLines(tab, t),
    modeLabel: tp.tabModeLabel(tab, t),
    databaseIconType: tp.tabDatabaseIconType(tab),
    iconClass: tp.tabIconClass(tab),
    isPreview: tp.isPreviewTab(tab),
    databaseDisplayName: tp.databaseDisplayNameForTab(tab.connectionId, tab.database, t),
    connectionGroup: tp.connectionGroupDisplayName(tab.connectionId, t) ?? null,
  }));
  const colorStyle = [];
  for (const connectionId of ["c-pg", "c-my", "c-rgb", "missing"])
    for (const active of [false, true]) for (const classic of [false, true]) colorStyle.push({ connectionId, color: CONNECTIONS[connectionId]?.color ?? null, active, classic, style: tp.tabColorStyle(base("x", { connectionId }), active, classic) ?? null });
  const dirtyTitleStyle = [true, false].map((dirty) => ({ dirty, style: tp.dirtyTabTitleStyle(dirty) ?? null }));

  const ids = ["a", "b", "c", "d"].map((id) => ({ id }));
  const closeActions = [];
  for (const active of [null, "a", "c", "zz"])
    for (const target of ["a", "c", "zz"]) closeActions.push({ tabIds: ids.map((x) => x.id), activeTabId: active, targetTabId: target, others: { tabIds: close.closeOtherTabsState(ids, active, target).tabs.map((x) => x.id), activeTabId: close.closeOtherTabsState(ids, active, target).activeTabId }, all: close.closeAllTabsState(ids, active) });

  const TITLES = ["query_10", "query_2", "Query_3", "query_1", "a.sql", "A.sql", "b", "B", "ä", "a", "z", "Z", "users@app", "users@App", "file10.sql", "file9.sql", "file1.sql", "item 2", "item 10", "item-1", "_x", "1", "10", "2", "", " space", "Ünïcode", "unicode", "中文", "日本"];
  const collator = (a, b) => a.localeCompare(b, undefined, { sensitivity: "base", numeric: true });
  const titleCollator = { options: { sensitivity: "base", numeric: true }, locale: Intl.DateTimeFormat().resolvedOptions().locale, sorted: [...TITLES].sort(collator), pairs: [] };
  for (let i = 0; i < TITLES.length; i++) for (let j = i + 1; j < TITLES.length; j += 3) titleCollator.pairs.push({ a: TITLES[i], b: TITLES[j], cmp: Math.sign(collator(TITLES[i], TITLES[j])) });
  return { connections: CONNECTIONS, sidebarLayout: SIDEBAR_LAYOUT, tabs: TABS, displayTitle, presentation: perTab, colorStyle, dirtyTitleStyle, closeActions, titleCollator };
}

// ---------------------------------------------------------------------------------------------
// Task 3: menu builders, navigation history, switcher
// ---------------------------------------------------------------------------------------------
/** Lucide icons are anonymous functional components; their vnode carries the kebab-case name. */
const iconName = (icon) => (icon ? (icon({}, { slots: {}, attrs: {}, emit() {} })?.props?.name ?? "unknown") : null);
function menuItem(item, fired) {
  const before = fired.length;
  item.action?.();
  return { label: item.label, icon: iconName(item.icon), visible: item.visible ?? null, disabled: item.disabled ?? null, shortcut: item.shortcut ?? null, variant: item.variant ?? null, iconClass: item.iconClass ?? null, action: fired.length > before ? fired.at(-1) : null };
}

async function navigationFixture(t) {
  const m = await importVue("lib/tabs/tabMenu.ts");
  const fired = [];
  const on = (name) => () => fired.push(name);
  const tabMenu = {
    renameDuplicate: [true, false].map((canRename) => ({ canRename, items: m.createRenameDuplicateTabItems({ tab: TABS[0], t, canRename, onRename: on("rename"), onDuplicate: on("duplicate") }).map((i) => menuItem(i, fired)) })),
    locate: [true, false].map((visible) => ({ visible, item: menuItem(m.createLocateTabMenuItem({ t, visible, onLocate: on("locate") }), fired) })),
    pin: [
      { label: t("contextMenu.pinTab"), iconClass: undefined },
      { label: t("contextMenu.unpinTab"), iconClass: "rotate-45" },
    ].map((o) => ({ ...o, iconClass: o.iconClass ?? null, item: menuItem(m.createPinTabMenuItem({ ...o, onToggle: on("togglePin") }), fired) })),
    close: menuItem(m.createCloseTabMenuItem({ label: t("contextMenu.closeTab"), onClose: on("close") }), fired),
    closeOther: [undefined, true, false].flatMap((disabled) => [undefined, "⌥⌘T"].map((shortcut) => ({ disabled: disabled ?? null, shortcut: shortcut ?? null, item: menuItem(m.createCloseOtherTabMenuItem({ label: t("contextMenu.closeOtherTabs"), disabled, shortcut, onClose: on("closeOthers") }), fired) }))),
    closeRight: [undefined, true, false].map((disabled) => ({ disabled: disabled ?? null, item: menuItem(m.createCloseRightTabMenuItem({ label: t("contextMenu.closeRightTabs"), disabled, onClose: on("closeRight") }), fired) })),
    closeLeft: [undefined, true, false].map((disabled) => ({ disabled: disabled ?? null, item: menuItem(m.createCloseLeftTabMenuItem({ label: t("contextMenu.closeLeftTabs"), disabled, onClose: on("closeLeft") }), fired) })),
    closeAll: [undefined, "destructive"].map((variant) => ({ variant: variant ?? null, item: menuItem(m.createCloseAllTabMenuItem({ label: t("contextMenu.closeAllTabs"), variant, onClose: on("closeAll") }), fired) })),
  };

  const nav = await importVue("lib/tabs/tabNavigationHistory.ts");
  const tabNavigationHistory = [];
  const scenario = (name, ops) => {
    let history = nav.createTabNavigationHistory();
    const steps = [];
    for (const op of ops) {
      if (op[0] === "visit") {
        history = nav.recordTabVisit(history, op[1]);
        steps.push({ op: "visit", tabId: op[1], history: clone(history) });
      } else {
        const [, direction, open, current] = op;
        const move = nav.moveInTabNavigationHistory(history, direction, new Set(open), current ?? null);
        if (move) history = move.history;
        steps.push({ op: "move", direction, openTabIds: open, currentTabId: current ?? null, result: move ? move.tabId : null, history: clone(history) });
      }
    }
    tabNavigationHistory.push({ name, steps });
  };
  scenario("visit and go back", [["visit", "a"], ["visit", "b"], ["visit", "c"], ["move", -1, ["a", "b", "c"], "c"], ["move", -1, ["a", "b", "c"], "b"], ["move", -1, ["a", "b", "c"], "a"], ["move", 1, ["a", "b", "c"], "a"]]);
  scenario("repeat visit ignored", [["visit", "a"], ["visit", "a"], ["visit", ""], ["visit", "b"]]);
  scenario("visit after back truncates forward", [["visit", "a"], ["visit", "b"], ["visit", "c"], ["move", -1, ["a", "b", "c"], "c"], ["visit", "d"], ["move", 1, ["a", "b", "c", "d"], "d"]]);
  scenario("closed tabs skipped", [["visit", "a"], ["visit", "b"], ["visit", "c"], ["move", -1, ["a", "c"], "c"], ["move", -1, ["c"], "a"]]);
  scenario("current id skipped", [["visit", "a"], ["visit", "b"], ["visit", "a"], ["move", -1, ["a", "b"], "a"]]);
  scenario("empty history", [["move", -1, ["a"], null], ["move", 1, ["a"], null]]);
  scenario("cap at 100", [...Array.from({ length: 105 }, (_, i) => ["visit", `t${i}`]), ["move", -1, Array.from({ length: 105 }, (_, i) => `t${i}`), "t104"]]);

  const sw = await importVue("lib/tabs/tabSwitcher.ts");
  const tabsFor = (ids) => ids.map((id) => ({ id }));
  const tabSwitcher = {
    order: [
      [["a", "b", "c", "d"], []],
      [["a", "b", "c", "d"], ["a", "c"]],
      [["a", "b", "c", "d"], ["c", "a", "c", "b"]],
      [["a", "b"], ["x", "b", "y"]],
      [[], ["a"]],
    ].map(([ids, mru]) => ({ tabIds: ids, mruIds: mru, order: sw.tabSwitcherOrder(tabsFor(ids), mru).map((x) => x.id) })),
    initialSelection: [0, 1, 2, 5].map((count) => ({ count, selection: sw.initialTabSwitcherSelection(count) })),
    move: [-1, 0, 1, 3].flatMap((current) => [-1, 1].flatMap((delta) => [0, 1, 4].map((count) => ({ current, delta, count, next: sw.moveTabSwitcherSelection(current, delta, count) })))),
  };

  const kb = await importVue("lib/tabs/tabSwitcherKeyboard.ts");
  const ev = (key, mods = {}) => ({ key, code: mods.code ?? (key.length === 1 ? `Key${key.toUpperCase()}` : key), ctrlKey: !!mods.ctrl, metaKey: !!mods.meta, altKey: !!mods.alt, shiftKey: !!mods.shift });
  const SHORTCUTS = ["Ctrl+Tab", "Mod+E", "Alt+`", "Shift+Mod+E", "F6", "Ctrl+Space"];
  const PLATFORMS = ["MacIntel", "Win32", "Linux x86_64"];
  const EVENTS = [ev("Tab", { ctrl: true }), ev("Tab", { ctrl: true, shift: true }), ev("e", { meta: true }), ev("e", { ctrl: true }), ev("E", { meta: true, shift: true }), ev("`", { alt: true, code: "Backquote" }), ev("F6"), ev(" ", { ctrl: true, code: "Space" }), ev("ArrowDown"), ev("ArrowUp"), ev("Enter"), ev("Escape"), ev("a")];
  const tabSwitcherKeyboard = { releaseKeys: [], keydown: [], controller: [] };
  for (const shortcut of SHORTCUTS)
    for (const platform of PLATFORMS) {
      for (const event of [ev("Tab", { ctrl: true }), ev("e", { meta: true }), ev("e", { ctrl: true, meta: true }), ev("F6")]) tabSwitcherKeyboard.releaseKeys.push({ shortcut, platform, event, keys: [...kb.tabSwitcherReleaseKeys(shortcut, event, platform)].sort() });
      for (const event of EVENTS) tabSwitcherKeyboard.keydown.push({ shortcut, platform, event, action: kb.tabSwitcherKeydownAction(event, shortcut, platform) });
    }
  for (const [shortcut, platform, opening, sequence] of [
    ["Ctrl+Tab", "MacIntel", ev("Tab", { ctrl: true }), [["down", ev("Tab", { ctrl: true })], ["up", ev("Tab")], ["up", ev("Control")]]],
    ["Mod+E", "MacIntel", ev("e", { meta: true }), [["down", ev("ArrowDown")], ["up", ev("Meta")]]],
    ["Mod+E", "Win32", ev("e", { ctrl: true }), [["down", ev("Escape")], ["up", ev("Control")]]],
    ["F6", "Linux x86_64", ev("F6"), [["down", ev("F6")], ["up", ev("F6")]]],
    ["Ctrl+Tab", "Win32", ev("Tab", { ctrl: true }), [["blur"], ["up", ev("Control")]]],
    ["Ctrl+Tab", "Win32", ev("Tab", { ctrl: true }), [["visibility", "visible"], ["visibility", "hidden"]]],
    ["Ctrl+Tab", "Win32", ev("Tab", { ctrl: true }), [["down", ev("Enter")], ["up", ev("Control")]]],
  ]) {
    let open = true;
    const actions = [];
    const controller = kb.createTabSwitcherKeyboardController({ isOpen: () => open, shortcut: () => shortcut, move: (d) => actions.push(`move:${d}`), commit: () => ((open = false), actions.push("commit")), cancel: () => ((open = false), actions.push("cancel")) }, platform);
    controller.rememberOpeningEvent(opening);
    const steps = [];
    for (const [kind, arg] of sequence) {
      const before = actions.length;
      const handled = kind === "down" ? controller.handleKeydownCapture({ ...arg, preventDefault() {}, stopPropagation() {} }) : kind === "up" ? controller.handleKeyup(arg) : kind === "blur" ? controller.handleWindowBlur() : controller.handleVisibilityChange(arg);
      steps.push({ kind, event: kind === "visibility" ? null : (arg ?? null), visibility: kind === "visibility" ? arg : null, handled, actions: actions.slice(before), open });
    }
    tabSwitcherKeyboard.controller.push({ shortcut, platform, opening, steps });
  }
  return { tabMenu, tabNavigationHistory, tabSwitcher, tabSwitcherKeyboard };
}

// ---------------------------------------------------------------------------------------------
// Task 6: open-tab persistence and UI state
// ---------------------------------------------------------------------------------------------
const PERSIST_TABS = [
  base("p-scratch", { title: "Query", sql: "select 1", createdAt: 1700000000000 }),
  base("p-scratch-clean", { title: "Query", sql: "select 2", originalSql: "select 2" }),
  base("p-empty", { title: "Query", sql: "" }),
  base("p-saved-clean", { title: "report.sql", sql: "select * from r", originalSql: "select * from r", savedSqlId: "s1" }),
  base("p-saved-dirty", { title: "report.sql", sql: "select * from r where x", originalSql: "select * from r", savedSqlId: "s1" }),
  base("p-saved-noorig", { title: "loaded.sql", sql: "select 9", savedSqlId: "s2" }),
  base("p-ext-clean", { title: "a.sql", sql: "select a", originalSql: "select a", externalSqlPath: "/w/a.sql", externalSqlFileVersion: { sizeBytes: 8, modifiedNs: "1", contentHash: "h" } }),
  base("p-ext-dirty", { title: "a.sql", sql: "", originalSql: "select a", externalSqlPath: "/w/a.sql", externalSqlIgnoredFileVersion: { sizeBytes: 9, modifiedNs: "2", contentHash: "i" }, externalSqlFileMissing: true }),
  base("p-pinned", { title: "Pinned", sql: "select 3", pinned: true, customTitle: true, catalog: "", schema: "public", editorViewport: { scrollTop: 10, scrollLeft: 2 }, editorSelection: { anchor: 3, head: 1 } }),
  base("p-data", { mode: "data", title: "users", tableMeta: { tableName: "users", schema: "public", columns: [{ name: "id", data_type: "int", is_nullable: false, column_default: null, is_primary_key: true, extra: null }], primaryKeys: ["id"] }, whereInput: "id > 1", orderByInput: "id DESC", resultPageLimit: 100, resultPageOffset: 200, resultEvicted: true, resultCacheKey: "tab:p-data:result", tableComment: "people" }),
  base("p-structure", { mode: "structure", title: "users", structureTableName: "users", structureDraft: { columns: [{ name: "id" }], dirty: true } }),
  base("p-runs", {
    title: "Runs",
    sql: "select 1; select 2",
    autoCommit: false,
    lastExecutedSql: "select 2",
    resultBaseSql: "select 2",
    resultSortedSql: "select 2 order by 1",
    resultSortColumn: "a",
    resultSortColumnIndex: 0,
    resultSortDirection: "desc",
    resultSortMode: "database",
    resultEvicted: true,
    resultCacheKey: "tab:p-runs:result",
    resultRuns: [
      { id: "r1", title: "Run 1", sequence: 1, sql: "select 1", createdAt: 1, pinned: true, activeResultIndex: 0, resultCacheKey: "k1", resultEvicted: true, result: { columns: [], rows: [] } },
      { id: "r2", title: "Run 2", sequence: 2, sql: "select 2", createdAt: 2, activeResultIndex: 1 },
    ],
    activeResultRunId: "r2",
    resultAutoSave: true,
    uiState: { activeOutputView: "summary", resultPaneOpen: false, page: { grid: { scrollTop: 5, columns: ["a", null, 1.5, true] } } },
  }),
  base("p-mq", { mode: "mq", title: "Kafka", connectionId: "c-kafka", mqTenant: "t1", mqInitialTab: "topics", autoCommit: true }),
  base("p-nacos", { mode: "nacos", title: "Nacos", nacosNamespace: "ns", nacosNamespaceName: "Namespace" }),
  base("p-objects", { mode: "objects", title: "o", objectBrowser: { schema: "public" }, objectSource: { objectType: "VIEW", name: "v" }, sourceView: true, mongoEditTarget: { collection: "c" } }),
  base("p-ui-bad", { title: "Q", sql: "x", uiState: { activeOutputView: "nope", resultPaneOpen: "yes", page: { grid: { big: "x".repeat(70000) } } } }),
];

async function persistenceFixture() {
  const otp = await importVue("lib/app/openTabsPersistence.ts");
  const ui = await importVue("lib/tabs/tabUiState.ts");
  const serialized = otp.serializeOpenTabs(PERSIST_TABS);
  const serializeOpenTabs = { tabs: PERSIST_TABS, serialized: clone(serialized), storageKeys: { openTabs: otp.OPEN_TABS_STORAGE_KEY, activeTab: otp.ACTIVE_TAB_STORAGE_KEY } };
  const raw = (extra) => ({ id: "r", title: "T", connectionId: "c-pg", database: "app", sql: "select 1", ...extra });
  const PAYLOADS = [
    ["round trip", { tabs: clone(serialized), activeTabId: "p-saved-dirty" }, {}],
    ["round trip pinned only", { tabs: clone(serialized), activeTabId: "p-saved-dirty" }, { filter: "pinned" }],
    ["round trip query only", { tabs: clone(serialized), activeTabId: null }, { queryOnly: true }],
    ["valid connections drop non-query tabs", { tabs: clone(serialized), activeTabId: "p-data" }, { validConnectionIds: ["c-my"] }],
    ["null payload", null, {}],
    ["tabs not an array", { tabs: { a: 1 }, activeTabId: "a" }, {}],
    ["invalid entries skipped", { tabs: [1, null, "x", { id: "a" }, raw({ id: "ok" }), raw({ id: "saved-no-sql", sql: undefined, savedSqlId: "s9" }), raw({ id: "bad-db", database: 3 })], activeTabId: 7 }, {}],
    ["active id missing falls back to first", { tabs: [raw({ id: "a" }), raw({ id: "b" })], activeTabId: "zz" }, {}],
    ["empty active id", { tabs: [raw({ id: "a" })], activeTabId: "" }, {}],
    ["selection clamped", { tabs: [raw({ id: "a", sql: "abc", editorSelection: { anchor: 10, head: -4.7 } })] }, {}],
    ["selection non-finite dropped", { tabs: [raw({ id: "a", editorSelection: { anchor: "1", head: 2 } })] }, {}],
    ["viewport negative clamped", { tabs: [raw({ id: "a", editorViewport: { scrollTop: -5, scrollLeft: 3.5 } })] }, {}],
    ["viewport invalid dropped", { tabs: [raw({ id: "a", editorViewport: { scrollTop: null, scrollLeft: 1 } })] }, {}],
    ["original sql rules", { tabs: [raw({ id: "ext", externalSqlPath: "/a.sql" }), raw({ id: "ext-orig", externalSqlPath: "/a.sql", originalSql: "o" }), raw({ id: "saved-empty", savedSqlId: "s", sql: "" }), raw({ id: "saved-sql", savedSqlId: "s", sql: "q" }), raw({ id: "plain-orig", originalSql: "select 1" }), raw({ id: "plain" }), raw({ id: "data", mode: "data", originalSql: "z" })] }, {}],
    ["result cache fields", { tabs: [raw({ id: "q", resultEvicted: true, resultCacheKey: "k" }), raw({ id: "d", mode: "data", resultEvicted: true, resultCacheKey: "k" }), raw({ id: "runs", resultRuns: [{ id: "r1", title: "Run 1", sequence: 1, sql: "s", createdAt: 1, resultCacheKey: "rk" }, { id: "r2", title: "Run 2", sequence: 2, sql: "s", createdAt: 2 }], activeResultRunId: "gone", resultAutoSave: "yes" }), raw({ id: "runs-active", resultRuns: [{ id: "r1", title: "Run 1", sequence: 1, sql: "s", createdAt: 1 }], activeResultRunId: "r1", resultAutoSave: false }), raw({ id: "runs-data", mode: "data", resultRuns: [{ id: "r1", title: "Run 1", sequence: 1, sql: "s", createdAt: 1 }], resultAutoSave: true })] }, {}],
    ["ui state restore", { tabs: [raw({ id: "a", uiState: { activeOutputView: "chart", resultPaneOpen: true, page: { grid: { a: 1 }, empty: {} } } }), raw({ id: "b", uiState: { activeOutputView: "bogus", page: "x" } })] }, {}],
  ];
  const restoreOpenTabsPayload = PAYLOADS.map(([name, payload, options]) => {
    const restored = otp.restoreOpenTabsPayload(clone(payload), options);
    return { name, payload: clone(payload), options, restored: clone(restored) };
  });
  const restoreOpenTabsState = [
    ["legacy json", JSON.stringify([raw({ id: "a" })]), "a"],
    ["legacy bad json", "{oops", "a"],
    ["legacy null", null, null],
  ].map(([name, rawTabs, rawActive]) => ({ name, rawTabs, rawActiveTabId: rawActive, restored: clone(otp.restoreOpenTabsState(rawTabs, rawActive)) }));

  const deep = (n) => (n === 0 ? 1 : { d: deep(n - 1) });
  const UI_STATES = [
    ["empty", {}],
    ["null", null],
    ["array", [1]],
    ["string", "x"],
    ["views", { activeOutputView: "messages", resultPaneOpen: false }],
    ["bad view", { activeOutputView: "grid", resultPaneOpen: 1 }],
    ["page", { page: { grid: { a: [1, "b", null, false], nested: { x: 1.25 } } } }],
    ["page not object", { page: [1, 2] }],
    ["page mode not object", { page: { grid: "x", chart: { a: 1 } } }],
    ["page empty mode dropped", { page: { grid: {} } }],
    ["depth 10 kept", { page: { grid: deep(8) } }],
    ["depth 11 dropped", { page: { grid: deep(10) } }],
    ["array 512 kept", { page: { grid: { a: Array.from({ length: 512 }, () => 0) } } }],
    ["array 513 dropped", { page: { grid: { a: Array.from({ length: 513 }, () => 0) } } }],
    ["128 keys kept", { page: { grid: Object.fromEntries(Array.from({ length: 128 }, (_, i) => [`k${i}`, i])) } }],
    ["129 keys dropped", { page: { grid: Object.fromEntries(Array.from({ length: 129 }, (_, i) => [`k${i}`, i])) } }],
    ["reserved keys skipped", { page: { grid: { prototype: 1, ok: 2 } } }],
    ["size just under budget", { page: { grid: { s: "x".repeat(65400) } } }],
    ["size over budget", { page: { grid: { s: "x".repeat(65536) } } }],
    ["multibyte over budget", { page: { grid: { s: "é".repeat(33000) } } }],
  ];
  const tabUiState = {
    maxBytes: ui.MAX_TAB_PAGE_UI_STATE_BYTES,
    sanitizeTabUiState: UI_STATES.map(([name, value]) => ({ name, value: clone(value), result: clone(ui.sanitizeTabUiState(clone(value))) })),
    sanitizeTabPageUiState: UI_STATES.slice(6).map(([name, value]) => ({ name, value: clone(value.page?.grid ?? value.page), result: clone(ui.sanitizeTabPageUiState(clone(value.page?.grid ?? value.page))) })),
  };
  return { serializeOpenTabs, restoreOpenTabsPayload, restoreOpenTabsState, tabUiState };
}

// ---------------------------------------------------------------------------------------------
// Task 7: result cache sizing, eviction and keys
// ---------------------------------------------------------------------------------------------
async function resultCacheFixture() {
  const qs = await importVue("lib/tabs/queryResultSize.ts");
  const rc = await importVue("lib/tabs/tabResultCache.ts");
  const RESULTS = [
    ["undefined", undefined],
    ["empty", { columns: [], rows: [] }],
    ["simple", { columns: ["id", "name"], rows: [[1, "a"], [2, null]], affected_rows: 0, execution_time_ms: 3 }],
    ["utf16 units", { columns: ["s"], rows: [["😀é中"], [""]] }],
    ["nested json cells", { columns: ["j"], rows: [[{ a: [1, 2, { b: "x" }] }], [[true, false]]], affected_rows: 0 }],
    ["big numbers as text", { columns: ["n"], rows: [["9007199254740993"], [1.5]], truncated: true, has_more: false }],
    ["shared reference counted once", null],
  ];
  const shared = ["x", "y"];
  const queryResultSize = RESULTS.map(([name, result]) => {
    const value = result === null ? { columns: ["a"], rows: [shared, shared] } : result;
    return { name, result: value ?? null, sharedRowReference: result === null, bytes: qs.estimateQueryResultBytes(value) };
  });
  const multi = { result: RESULTS[2][1], results: [RESULTS[2][1], RESULTS[3][1]] };
  const queryResultsSize = [
    { name: "results list", bytes: qs.estimateQueryResultsBytes(multi.result, multi.results) },
    { name: "empty list falls back to result", bytes: qs.estimateQueryResultsBytes(multi.result, []) },
    { name: "nothing", bytes: qs.estimateQueryResultsBytes(undefined, undefined) },
  ];
  const entries = [
    { id: "a", estimatedBytes: 100, accessedAt: 5 },
    { id: "b", estimatedBytes: 300, accessedAt: 1 },
    { id: "c", estimatedBytes: 50, accessedAt: 3 },
    { id: "d", estimatedBytes: 500, accessedAt: 4 },
    { id: "e", estimatedBytes: 10, accessedAt: 3 },
  ];
  const selectInactiveResultEvictions = [
    [entries, 10000, 10],
    [entries, 600, 10],
    [entries, 10000, 2],
    [entries, 0, 0],
    [entries, 950, 5],
    [[], 0, 0],
  ].map(([list, maxBytes, maxCount]) => ({ entries: list, maxBytes, maxCount, evicted: qs.selectInactiveResultEvictions(list, maxBytes, maxCount) }));
  const meta = (key, byteSize, createdAt, lastAccessedAt) => ({ key, rowCount: 1, columnCount: 1, byteSize, createdAt, lastAccessedAt });
  const now = 1_000_000;
  const metadata = [meta("tab:a:result", 100, now - 10, now - 10), meta("tab:b:result", 200, now - 100000, now - 50000), meta("tab:c:result", 300, now - 5000, now - 1), meta("tab:d:result", 400, now - 100000, now - 100000), meta("run:x", 50, now - 10, now - 5000), meta("run:w", 50, now - 10, now - 5000)];
  const selectResultCachePruneKeys = [
    [{ liveKeys: [], maxBytes: 10000, orphanGraceMs: 60000 }],
    [{ liveKeys: ["tab:b:result"], maxBytes: 10000, orphanGraceMs: 60000 }],
    [{ liveKeys: ["tab:a:result", "tab:b:result", "tab:c:result", "tab:d:result"], maxBytes: 500, orphanGraceMs: 60000 }],
    [{ liveKeys: [], maxBytes: 0, orphanGraceMs: -1 }],
    [{ liveKeys: ["tab:c:result"], maxBytes: 350, orphanGraceMs: 1000000, maxAgeMs: 4000 }],
    [{ liveKeys: [], maxBytes: -5, orphanGraceMs: 1000000, maxAgeMs: -1 }],
  ].map(([options]) => ({ metadata, options, now, ...rc.selectResultCachePruneKeys(metadata, options, now) }));
  const tabResultCacheKey = ["abc", "", "uuid-1234", "a:b"].map((tabId) => ({ tabId, key: rc.tabResultCacheKey(tabId) }));
  const snapshots = [
    ["one result", { result: { columns: ["id", "name"], rows: [[1, "a"], [2, null]], affected_rows: 0, execution_time_ms: 1 }, activeResultIndex: 0, cachedAt: 1700000000000 }],
    ["result list", { results: [{ columns: ["x"], rows: [["y"]], affected_rows: 0, execution_time_ms: 1 }], activeResultIndex: 0, cachedAt: 1700000000001 }],
  ];
  const tabResultSnapshotBytes = snapshots.map(([name, snapshot]) => ({ name, snapshot, base64: Buffer.from(rc.encodeTabResultSnapshot(snapshot)).toString("base64"), decoded: clone(rc.decodeTabResultSnapshot(rc.encodeTabResultSnapshot(snapshot))) }));
  return { queryResultSize, queryResultsSize, selectInactiveResultEvictions, selectResultCachePruneKeys, tabResultCacheKey, tabResultSnapshotBytes };
}

// ---------------------------------------------------------------------------------------------
// Task 8: history and right-panel transitions
// ---------------------------------------------------------------------------------------------
async function historyFixture() {
  const kind = await importVue("lib/history/historyActivityKind.ts");
  const restore = await importVue("lib/history/historyRestoreTarget.ts");
  const range = await importVue("lib/history/historyTimeRange.ts");
  const search = await importVue("lib/history/historySearch.ts");
  const ai = await importVue("lib/history/historyAiAnalysis.ts");
  const st = await importVue("stores/settingsStore.ts");
  const SQL = ["select 1", "  WITH x AS (select 1) select * from x", "show tables", "desc t", "explain select 1", "insert into t values (1)", "update t set a = 1", "DELETE FROM t", "merge into t", "replace into t", "truncate t", "create table t (a int)", "ALTER TABLE t ADD c int", "drop view v", "rename table a to b", "select 1; update t set a = 1", "select 1; drop table t", "-- update t\nselect 1", "/* drop */ select 1", "# insert\nselect 1", "select '--'; update t", "call proc()", "", ";;", "vacuum", "set names utf8", "update/* x */t set a=1"];
  const historyActivityKind = {
    classify: SQL.map((sql) => ({ sql, kind: kind.classifySqlActivityKind(sql) })),
    resolve: [
      [{ activity_kind: "import" }],
      [{ activity_kind: "transfer", sql: "select 1" }],
      [{ activity_kind: "redis_command", operation: "SET" }],
      [{ activity_kind: "query", operation: "UPDATE", sql: "select 1" }],
      [{ operation: "CREATE INDEX" }],
      [{ operation: " insert " }],
      [{ operation: "DATA CHANGE", sql: "delete from t" }],
      [{ operation: "", sql: "drop table t" }],
      [{ sql: "select 1" }],
      [{}],
      [{ activity_kind: "schema_change" }],
    ].map(([entry]) => ({ entry, kind: kind.resolveHistoryActivityKind(entry) })),
  };
  const connections = { ...CONNECTIONS, "c-sqlite": { id: "c-sqlite", name: "Lite", db_type: "sqlite", database: "/data/app.db", host: "/data/app.db" }, "c-d1": { id: "c-d1", name: "D1", db_type: "cloudflare-d1", database: "" }, "c-pg-nodb": { id: "c-pg-nodb", name: "PG", db_type: "postgres", database: "" } };
  const entry = (extra) => ({ id: "h", connection_name: "x", database: "", sql: "select 1", executed_at: "2026-11-07T08:00:00Z", execution_time_ms: 1, success: true, ...extra });
  const tab = (extra) => ({ id: "t", title: "", connectionId: "c-pg", database: "app", schema: "public", sql: "", mode: "query", ...extra });
  const historyRestoreTarget = [
    ["entry target", entry({ connection_id: "c-my", database: "shop" }), tab({}), "c-pg"],
    ["entry without database uses tab", entry({ connection_id: "c-pg" }), tab({}), undefined],
    ["entry without connection uses tab", entry({}), tab({ connectionId: "c-my", database: "shop", schema: "s" }), undefined],
    ["nothing uses first connection default db", entry({}), undefined, "c-pg-nodb"],
    ["no connection at all", entry({}), undefined, undefined],
    ["crdb default database", entry({ connection_id: "c-crdb" }), undefined, undefined],
    ["sqlite file namespace", entry({ connection_id: "c-sqlite", database: "/data/app.db" }), undefined, undefined],
    ["sqlite attached namespace", entry({ connection_id: "c-sqlite", database: "aux" }), undefined, undefined],
    ["sqlite empty", entry({ connection_id: "c-sqlite" }), undefined, undefined],
    ["d1 main", entry({ connection_id: "c-d1" }), undefined, undefined],
    ["unknown connection", entry({ connection_id: "gone", database: "x" }), undefined, undefined],
    ["schema kept only on same db", entry({ connection_id: "c-pg", database: "other" }), tab({}), undefined],
  ].map(([name, e, activeTab, first]) => ({ name, entry: e, activeTab: activeTab ?? null, firstConnectionId: first ?? null, target: clone(restore.resolveHistorySqlRestoreTarget({ entry: e, activeTab, firstConnectionId: first, getConfig: (id) => connections[id] })) }));
  const RANGES = [
    { startDate: "", endDate: "" },
    { startDate: "2026-11-07", endDate: "" },
    { startDate: "", endDate: "2026-11-06" },
    { startDate: "2026-11-01", endDate: "2026-11-07" },
    { startDate: "2026-11-08", endDate: "2026-11-01" },
    { startDate: "2026-02-30", endDate: "" },
    { startDate: " 2026-11-07 ", endDate: "bad" },
  ];
  const historyTimeRange = {
    timezone: "UTC",
    hasRange: RANGES.map((r) => ({ range: r, has: range.hasHistoryDateRange(r) })),
    valid: RANGES.map((r) => ({ range: r, valid: range.historyDateRangeIsValid(r) })),
    matches: RANGES.flatMap((r) => ["2026-11-07T00:00:00Z", "2026-11-07T23:59:59.999Z", "2026-11-08T00:00:00Z", "2026-10-31T23:59:59Z", "not a date", "2026-11-06 12:00:00"].map((executedAt) => ({ range: r, executedAt, matches: range.historyEntryMatchesDateRange(executedAt, r) }))),
  };
  const conn = (connection_id, connection_name) => ({ connection_id, connection_name });
  const db = (connection_id, connection_name, database) => ({ connection_id, connection_name, database });
  const historySearch = [
    [conn("c1", "A"), [db("c1", "A", "app")]],
    [conn("c1", "A"), [db("c2", "A", "app")]],
    [conn("c1", "A"), [db("c1", "A", "")]],
    [conn(undefined, "A"), [db(undefined, "A", "app")]],
    [conn(undefined, "A"), [db("c1", "A", "app")]],
    [conn("", ""), [db("", "", "app")]],
    [conn(undefined, "A"), []],
  ].map(([connection, databases]) => ({ connection: clone(connection), databases: clone(databases), selected: search.historyConnectionHasSelectedDatabase(connection, databases) }));
  const canRollbackHistoryEntry = [
    { connection_id: "c1", database: "app", rollback_sql: "delete from t" },
    { connection_id: " ", database: "app", rollback_sql: "x" },
    { connection_id: "c1", database: "", rollback_sql: "x" },
    { connection_id: "c1", database: "app", rollback_sql: "  " },
    { connection_id: "c1", database: "app", rollback_sql: null },
    { database: "app", rollback_sql: "x" },
  ].map((e) => ({ entry: clone(e), canRollback: ai.canRollbackHistoryEntry(e) }));
  const PANELS = st.RIGHT_SIDEBAR_PANEL_IDS;
  const states = Array.from({ length: 16 }, (_, bits) => Object.fromEntries(PANELS.map((p, i) => [p, !!(bits & (1 << i))])));
  const transitionRightSidebarPanels = states.flatMap((current) => PANELS.flatMap((panel) => [true, false].flatMap((open) => [true, false].map((exclusive) => ({ current, panel, open, exclusive, next: st.transitionRightSidebarPanels(current, panel, open, exclusive) })))));
  const enforceRightSidebarPanelExclusivity = states.flatMap((current) => [undefined, ...PANELS].map((preferred) => ({ current, preferred: preferred ?? null, next: st.enforceRightSidebarPanelExclusivity(current, preferred) })));
  return { historyActivityKind, historyRestoreTarget: { connections, cases: historyRestoreTarget }, historyTimeRange, historySearch, canRollbackHistoryEntry, rightSidebarPanelIds: [...PANELS], transitionRightSidebarPanels, enforceRightSidebarPanelExclusivity, settingsStoreImport: "stores/settingsStore.ts imported directly (no store instance needed)" };
}

// ---------------------------------------------------------------------------------------------
// Task 9: SQL Library
// ---------------------------------------------------------------------------------------------
const file = (id, name, extra = {}) => ({ id, connectionId: "c-pg", name, database: "app", sql: "select 1", createdAt: "2026-01-01T00:00:00Z", updatedAt: "2026-01-01T00:00:00Z", ...extra });
const FILES = [
  file("f1", "report.sql", { openCount: 3, openedAt: "2026-11-06T08:09:10Z" }),
  file("f2", "Report_copy2.sql", { openCount: 3, openedAt: "2026-11-06T08:09:10Z", updatedAt: "2026-02-01T00:00:00Z" }),
  file("f3", "report_copy1.sql", { openCount: 0 }),
  file("f4", "users daily.sql", { schema: "public", sql: "select * from public.users", openedAt: "2026-10-20T00:00:00Z" }),
  file("f5", "item10.sql", { openCount: 1, openedAt: "2026-09-01T00:00:00Z" }),
  file("f6", "item9.sql", { openCount: 1, openedAt: "2026-09-01T00:00:00Z" }),
  file("f7", "other db.sql", { database: "other", openCount: 9, openedAt: "2026-11-07T00:00:00Z" }),
  file("f8", "cat.sql", { catalog: "hive", openCount: 2 }),
  file("f9", "mysql.sql", { connectionId: "c-my", database: "shop", openCount: 5, openedAt: "bad date" }),
  file("f10", "Ärger.sql", { folderId: "fold-a" }),
  file("f11", "arger.sql", { folderId: "fold-b" }),
  file("f12", "users.sql", { schema: "audit", openCount: 1, openedAt: "2026-11-07T08:09:10Z" }),
];

async function savedSqlFixture() {
  const fn = await importVue("lib/savedSql/savedSqlFileName.ts");
  const hist = await importVue("lib/savedSql/savedSqlHistory.ts");
  const tree = await importVue("lib/savedSql/savedSqlDatabaseTree.ts");
  const clip = await importVue("lib/savedSql/savedSqlClipboard.ts");
  const counts = await importVue("lib/savedSql/savedSqlFolderCounts.ts");
  const target = await importVue("lib/savedSql/savedSqlExecutionTarget.ts");
  const NAMES = ["a", "a.sql", "A.SQL", " spaced name ", "", "   ", "x.sql.sql", "x.sqlx", "report.Sql", ".sql"];
  const savedSqlFileName = NAMES.map((name) => ({ name, ensured: fn.ensureSqlExtension(name), stripped: fn.stripSqlExtension(name) }));
  const SCOPES = [{}, { limit: 6 }, { connectionId: "c-pg" }, { connectionId: "c-pg", database: "app", limit: 6 }, { connectionId: "c-pg", database: "app", schema: "public", tableName: "users" }, { connectionId: "c-pg", catalog: null }, { connectionId: "c-pg", catalog: "hive" }, { database: "" }, { limit: 0 }, { limit: -2 }, { connectionId: "c-pg", tableName: "REPORT" }];
  const savedSqlHistory = {
    now: NOW,
    files: FILES,
    rank: SCOPES.map((scope) => ({ scope, ranked: hist.rankSavedSqlHistory(FILES, { ...scope, now: NOW }).map((f) => f.id) })),
    score: FILES.map((f) => ({ id: f.id, score: hist.savedSqlHistoryScore(f, NOW) })),
    matches: FILES.flatMap((f) => SCOPES.slice(2, 8).map((scope) => ({ id: f.id, scope, matches: hist.savedSqlMatchesHistoryScope(f, scope) }))),
  };
  const index = tree.indexSavedSqlFilesByDatabase(FILES);
  const dbNode = (id, connectionId, database, catalog, children) => ({ id, label: database, type: "database", connectionId, database, catalog, children });
  const DB_NODES = [dbNode("n-app", "c-pg", "app"), dbNode("n-hive", "c-pg", "app", "hive"), dbNode("n-empty", "c-pg", "none"), dbNode("n-noconn", undefined, "app"), dbNode("n-nodb", "c-pg", undefined)];
  const savedSqlDatabaseTree = {
    scopeKeys: [{ connectionId: "c", database: "d" }, { connectionId: "c", database: "d", catalog: "" }, { connectionId: "c", database: "d", catalog: "k" }].map((scope) => ({ scope, key: tree.savedSqlDatabaseScopeKey(scope) })),
    index: [...index.entries()].map(([key, files]) => ({ key, fileIds: files.map((f) => f.id) })),
    filesForDatabase: [
      { connectionId: "c-pg", database: "app" },
      { connectionId: "c-pg", database: "app", catalog: "hive" },
      { connectionId: "c-my", database: "shop" },
      { connectionId: "c-pg", database: "missing" },
    ].map((scope) => ({ scope, fromList: tree.savedSqlFilesForDatabase(FILES, scope).map((f) => f.id), fromIndex: tree.savedSqlFilesForDatabase(index, scope).map((f) => f.id) })),
    rootNode: DB_NODES.map((node) => ({ node: clone(node), root: clone(tree.buildDatabaseSavedSqlRootNode(node, FILES)), rootWithExpandedExisting: clone(tree.buildDatabaseSavedSqlRootNode(node, FILES, { id: "x", label: "", type: "saved-sql-root", isExpanded: true })) })),
    decorate: (() => {
      const nodes = [{ id: "conn", label: "PG", type: "connection", connectionId: "c-pg", children: [dbNode("n-app", "c-pg", "app", undefined, [{ id: "n-app:tables", label: "Tables", type: "group" }]), dbNode("n-empty", "c-pg", "none", undefined, [])] }, { id: "leaf", label: "x", type: "table" }];
      const decorated = tree.decorateDatabaseSavedSqlTreeNodes(nodes, FILES);
      return { nodes, decorated: clone(decorated), stripped: clone(tree.stripDatabaseSavedSqlTreeNodes(decorated)) };
    })(),
  };
  const node = (type, extra = {}) => ({ id: `${type}-n`, label: "", type, connectionId: "c-pg", database: "app", ...extra });
  const savedSqlClipboard = {
    fileIds: [{ nodes: [node("saved-sql-file", { savedSqlId: "f1" }), node("saved-sql-file", { savedSqlId: "f1" }), node("saved-sql-file"), node("table", { savedSqlId: "f9" }), node("saved-sql-file", { savedSqlId: "f2" })] }].map(({ nodes }) => ({ nodes, ids: clip.savedSqlClipboardFileIds(nodes) })),
    pasteTarget: [node("database"), node("saved-sql-root", { catalog: "hive", schema: "s" }), node("saved-sql-file"), node("table"), node("database", { connectionId: "" }), node("database", { database: undefined }), node("database", { database: "" })].map((n) => ({ node: clone(n), target: clone(clip.savedSqlPasteTargetForNode(n)) })),
    nextCopyName: [
      ["report.sql", []],
      ["report.sql", ["report_copy1.sql"]],
      ["report", ["REPORT_COPY1.SQL", "report_copy2"]],
      ["report_copy3.sql", ["report_copy1.sql"]],
      ["_copy2.sql", []],
      ["a b.sql", ["a b_copy1.sql", "a b_copy3.sql"]],
    ].map(([source, taken]) => ({ source, taken, name: clip.nextSavedSqlCopyName(source, new Set(taken)) })),
  };
  const folders = [{ id: "root-a" }, { id: "child-a1", parentFolderId: "root-a" }, { id: "child-a2", parentFolderId: "root-a" }, { id: "grand", parentFolderId: "child-a1" }, { id: "loop-1", parentFolderId: "loop-2" }, { id: "loop-2", parentFolderId: "loop-1" }, { id: "top", parentFolderId: "" }];
  const filesIn = { "": 1, "root-a": 2, "child-a1": 1, "child-a2": 0, grand: 3, "loop-1": 1, "loop-2": 2, top: 4 };
  const savedSqlFolderCounts = { folders, filesInFolder: filesIn, counts: ["root-a", "child-a1", "grand", "loop-1", "", "missing", "top"].map((folderId) => ({ folderId, count: counts.savedSqlFolderBranchFileCount(folderId, folders, (id) => Array.from({ length: filesIn[id] ?? 0 })) })) };
  const current = { connectionId: "c-my", database: "shop", schema: "s", catalog: undefined };
  const savedSqlExecutionTarget = {
    fromFile: [FILES[0], FILES[7], FILES[3]].map((f) => ({ fileId: f.id, target: clone(target.savedSqlExecutionTargetFromFile(f)) })),
    fromTab: [undefined, { connectionId: "", database: "x" }, { connectionId: "c-pg", database: "app", schema: "public", catalog: "k" }].map((t) => ({ tab: t ?? null, target: clone(target.savedSqlExecutionTargetFromTab(t)) })),
    resolve: ["saved", "current"].flatMap((mode) => [current, undefined].map((cur) => ({ fileId: FILES[3].id, mode, currentTarget: cur ? clone(cur) : null, target: clone(target.resolveSavedSqlExecutionTarget(FILES[3], mode, cur)) }))),
    defaultForWrite: [current, { connectionId: "c-pg", database: "app", catalog: "hive" }].map((c) => ({ currentTarget: clone(c), target: clone(target.savedSqlDefaultTargetForWrite(c)) })),
  };
  return { savedSqlFileName, savedSqlHistory, savedSqlDatabaseTree, savedSqlClipboard, savedSqlFolderCounts, savedSqlExecutionTarget };
}

// ---------------------------------------------------------------------------------------------
// Task 10: SQL file folders
// ---------------------------------------------------------------------------------------------
async function sqlFileFoldersFixture() {
  const sf = await importVue("lib/sqlFile/sqlFileFolders.ts");
  const ops = [];
  const step = (op, value) => {
    if (op === "set") storage.setItem("dbx-sql-file-folders", value);
    if (op === "setFilter") value === null ? storage.removeItem("dbx-sql-file-filter") : storage.setItem("dbx-sql-file-filter", value);
    if (op === "saveFolders") sf.saveSqlFileFolderPaths(value);
    if (op === "saveFilter") sf.saveSqlFileFilter(value);
    ops.push({ op, value: value ?? null, folders: sf.getSqlFileFolderPaths(), filter: sf.getSqlFileFilter(), storedFolders: storage.getItem("dbx-sql-file-folders"), storedFilter: storage.getItem("dbx-sql-file-filter") });
  };
  storage.removeItem("dbx-sql-file-folders");
  storage.removeItem("dbx-sql-file-filter");
  step("read");
  step("set", JSON.stringify(["/a", 3, "/b", null]));
  step("set", "{oops");
  step("set", JSON.stringify({ a: 1 }));
  step("saveFolders", ["/work/sql", "/tmp/x y"]);
  step("saveFolders", []);
  step("setFilter", "  ");
  step("setFilter", " *.psql ");
  step("saveFilter", "  ");
  step("saveFilter", " *.sql;*.ddl ");
  return { storageKeys: { folders: "dbx-sql-file-folders", filter: "dbx-sql-file-filter" }, defaultFilter: sf.DEFAULT_SQL_FILE_FILTER, ops };
}

export async function buildFixture() {
  const t = await englishT();
  return {
    generatedBy: "scripts/gpui/tabs-parity.mjs",
    clock: `${NOW_ISO} (TZ=UTC)`,
    ...(await presentationFixture(t)),
    ...(await navigationFixture(t)),
    ...(await persistenceFixture()),
    ...(await resultCacheFixture()),
    ...(await historyFixture()),
    ...(await savedSqlFixture()),
    sqlFileFolders: await sqlFileFoldersFixture(),
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("tabs-parity.mjs");
if (isMain) writeOrCheck(OUTPUT, await buildFixture(), "scripts/gpui/tabs-parity.mjs");
