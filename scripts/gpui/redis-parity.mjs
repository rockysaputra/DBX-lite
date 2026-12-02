#!/usr/bin/env node
// Records how Vue's Redis helpers behave, as replayable cases for the GPUI port
// (crates/dbx-gpui/tests/redis_sidebar.rs; plan docs/superpowers/plans/2026-11-24-gpui-p5-2-redis-base.md
// Task 2). Later P5.2 tasks append their own sections. Paths are relative to apps/desktop/src:
//
// - Section `alias`: lib/redis/redisDatabaseAlias.ts (`normalizeRedisDatabaseAliases`,
//   `redisDatabaseAlias`, `redisDatabaseLabel`). `harvest` holds every call the Vue spec
//   lib/__tests__/redis/redisDatabaseAlias.spec.ts makes (spec-harvest.mjs); `normalize`, `alias`
//   and `label` hold 30 hand cases (`"03"`, `"-1"`, `" x "`, arrays, numbers as keys ...).
//
// - Section `keyPattern`: lib/redis/redisKeyPattern.ts (`escapeRedisGlobText`, `redisKeySearchPattern`,
//   `redisGroupSubtreePattern`, `redisFuzzySearchScanBudget`); the spec harvest plus hand cases. A NaN argument
//   is `{"$number": "NaN"}`.
// - Section `batch`: lib/redis/redisKeyBatch.ts (`chunkRedisKeyRaws` as chunk lengths and first keys,
//   `collectUniqueRedisKeys` as unique raws and the loaded set afterwards).
// - Section `infiniteScroll`: lib/redis/redisKeyInfiniteScroll.ts (`shouldLoadMoreRedisKeys`): the spec harvest
//   plus a hand matrix.
// - Section `ttl`: lib/redis/redisAutoRefresh.ts (`computeTtlCountdownValue`, `computeDisplayTtl`,
//   `computeTtlForExpiryEdit`), lib/common/ttlFormat.ts (`formatTtl`, with a `t` that returns `key:count`) and
//   `redisTtlBadgeText` / `redisTtlBadgeClass` of RedisKeyBrowser.vue (compiled from the .vue text; the class
//   string is recorded as a tone: amber = noExpiry, red = soon, else normal).
//
// - Section `history`: lib/redis/redisKeySearchHistory.ts over an in-memory `localStorage` (safeStorage.ts reads
//   `globalThis.localStorage`). Each scenario is a stored start value (`initial`, a raw string or null), a list of
//   `remember` / `forget` / `load` ops with the result each returned, and the `final` stored JSON (null when
//   unparsable). The cases of RedisKeyBrowser.searchHistory.spec.ts that touch the history are replayed as ops
//   (the spec mounts the whole browser); 36 hand scenarios follow (the 20-entry cap, case-different duplicates,
//   forget to empty, query filters, scopes holding U+0001, corrupt stored values).
// - Section `templates`: lib/redis/redisKeyTemplates.ts (`normalizeRedisKeyTemplates` over strings, arrays and
//   non-lists, `resolveRedisKeyTemplates`, `filterRedisKeyTemplates`, `redisKeyTemplatesToTextarea`); the spec
//   harvest (lib/__tests__/redis/redisKeyTemplates.spec.ts) plus hand cases.
// - Section `expiry`: lib/redis/redisExpiry.ts (`parseRedisTtl`, `redisExpiryModeForTtl`, `validateRedisExpiry`,
//   `applyRedisBatchExpiryPolicy`). The spec (lib/redis/redisExpiry.spec.ts) cannot run under the Node stand-in
//   (`vi.fn`), so its cases are hand cases here: the TTL inputs, the mode map, validation with `now` placed
//   relative to the date's own instant (`nowOffsetMs`, so the fixture does not depend on the machine's zone) and
//   14 batch scenarios over a recording transport (0, 1, 1000, 1001, 2500 keys, duplicates, missing keys and a
//   chunk that throws). The spec's file hash is in `sourceHashes`, so a changed spec drifts the check.
//
// Each record is `{ fn, args, result }`; `undefined` arguments and results are `null`. The hand
// cases avoid two non-canonical keys that collide on one index (`"03"` and `"003"`): JS resolves
// them by insertion order, which a Rust `HashMap` cannot keep.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/redis-parity.mjs [--check]
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { ROOT, SRC, evalSfcDeclaration, importVue, installLocalStorage, sfcDeclaration, sfcScript, sha256, writeOrCheck } from "./parity-harness.mjs";
import { plain, prepareHarvest, runSpecs } from "./spec-harvest.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/redis-parity.json");
const SCRIPT = "scripts/gpui/redis-parity.mjs";
const RDA = "lib/redis/redisDatabaseAlias.ts";
const RDA_SPEC = "lib/__tests__/redis/redisDatabaseAlias.spec.ts";

const RKP = "lib/redis/redisKeyPattern.ts";
const RKP_SPEC = "lib/__tests__/redis/redisKeyPattern.spec.ts";
const RKBATCH = "lib/redis/redisKeyBatch.ts";
const RKI = "lib/redis/redisKeyInfiniteScroll.ts";
const RKI_SPEC = "lib/__tests__/redis/redisKeyInfiniteScroll.spec.ts";
const RAR = "lib/redis/redisAutoRefresh.ts";
const RAR_SPEC = "lib/__tests__/redis/redisAutoRefresh.spec.ts";
const TTLF = "lib/common/ttlFormat.ts";
const RKB = "components/redis/RedisKeyBrowser.vue";
const RKT = "lib/redis/redisKeyTree.ts";
const RCKH = "lib/redis/redisCreateKeyTypeHelp.ts";
const RCKH_SPEC = "lib/__tests__/redis/redisCreateKeyTypeHelp.spec.ts";
const RKH = "lib/redis/redisKeySearchHistory.ts";
const RKM = "lib/redis/redisKeyTemplates.ts";
const RKM_SPEC = "lib/__tests__/redis/redisKeyTemplates.spec.ts";
const RE = "lib/redis/redisExpiry.ts";
const RE_SPEC = "lib/redis/redisExpiry.spec.ts";

const harvest = prepareHarvest({ [RDA]: "all", [RKP]: "all", [RKBATCH]: "all", [RKI]: "all", [RAR]: "all", [TTLF]: "all", [RCKH]: "all", [RKM]: "all", [RE]: "all" });
await harvest.loadReal();
const rda = await importVue(RDA);
const rkp = await importVue(RKP);
const rkbatch = await importVue(RKBATCH);
const rki = await importVue(RKI);
const rar = await importVue(RAR);
const ttlf = await importVue(TTLF);
const rkt = await importVue(RKT);
const rckh = await importVue(RCKH);
const rkh = await importVue(RKH);
const rkm = await importVue(RKM);
const re = await importVue(RE);
const dtp = await importVue("components/ui/date-time-picker/dateTimePicker.ts");
const intlDate = await import("@internationalized/date");

const orNull = (value) => (value === undefined ? null : plain(value));

function record(fn, args) {
  return { fn, args: args.map(orNull), result: orNull(rda[fn](...args)) };
}

const NORMALIZE_INPUTS = [
  { 0: "  default  ", "03": " orders ", invalid: "ignored", 4: "" },
  { 0: " " },
  {},
  null,
  [],
  ["a", "b"],
  "text",
  12,
  { "-1": "neg", 2: "ok" },
  { "": "empty key", 1: "one" },
  { " 7 ": "spaces in key", " x ": "bad" },
  { 1.5: "fraction", "2.0": "two", "1e1": "ten" },
  { 5: 5, 6: null, 7: ["x"], 8: { a: 1 }, 9: " nine " },
  { "0x10": "hex", "-0": "negzero", "+3": "plus" },
];

const ALIAS_AGAINST = { 3: "orders", 0: "  padded  ", 12: "twelve" };
const ALIAS_CASES = [
  [ALIAS_AGAINST, "3"],
  [ALIAS_AGAINST, "03"],
  [ALIAS_AGAINST, 3],
  [ALIAS_AGAINST, "0"],
  [ALIAS_AGAINST, "-1"],
  [ALIAS_AGAINST, " 12 "],
];

const LABEL_CASES = [
  [3, { 3: "orders" }, 128],
  [0, undefined, 0],
  [2, { 2: "cache" }, undefined],
  ["03", { 3: "orders" }, 4],
  ["-1", { 1: "x" }, 5],
  [" x ", undefined, undefined],
  [" 7 ", { 7: "seven" }, 1],
  ["", { 0: "root" }, 2],
  [1.5, undefined, 9],
  ["abc", { 3: "orders" }, undefined],
];

async function buildHarvest(spec = RDA_SPEC) {
  const cases = await runSpecs([spec]);
  return cases.map((c) => {
    const entry = { test: c.test, fn: c.fn, args: c.args.map(orNull) };
    if (c.throws !== undefined) entry.error = true;
    else entry.result = orNull(c.result);
    return entry;
  });
}


function call(mod, fn, args) {
  return { fn, args: args.map(orNull), result: orNull(mod[fn](...args)) };
}

// ---------------------------------------------------------------------------- keyPattern
const NASTY = ["", " ", "a", "a*b", "a?b", "a[b]", "a\\b", "*?[]\\", "\\\\", "[[]]", "user:*:name", "a b", "日本語*", "x\u0000y*", "**", "?", "[", "]", "\\*", "é[é]"];
const SEARCH_INPUTS = [
  "", "  ", "user:*", " user:* ", "a*b", "\tkey\n", "\u00a0x\u00a0", "\u0085x\u0085", "\ufeffx\ufeff", "\u200bx\u200b", "\u2028x\u2029", "\u180ex\u180e", "a b", "[x]", "\\", "日本 語",
];
const SUBTREE_CASES = [
  [["a"], ":"], [["a", "b"], ":"], [["a*", "b?"], ":"], [[], ":"], [["a"], "::"], [["a", "b", "c"], "/"], [["a"], ""], [["[x]", "\\"], ":"],
  [["日本", "語"], "."], [["", "a"], ":"], [["a:b", "c"], ":"], [["x\u0000y"], ":"],
];
const BUDGET_INPUTS = [0, 1, 49_999, 50_000, 50_001, 378_543, 999_999, 1_000_000, 1_000_001, 2_000_000, NaN, -5, 49_999.9, Infinity, 1e21];

function keyPatternSection() {
  return {
    escape: NASTY.map((v) => call(rkp, "escapeRedisGlobText", [v])),
    search: SEARCH_INPUTS.flatMap((v) => [call(rkp, "redisKeySearchPattern", [v, false]), call(rkp, "redisKeySearchPattern", [v, true])]),
    subtree: SUBTREE_CASES.map(([segments, sep]) => call(rkp, "redisGroupSubtreePattern", [segments, sep])),
    budget: BUDGET_INPUTS.map((n) => call(rkp, "redisFuzzySearchScanBudget", [n])),
    constants: {
      budget: rkp.REDIS_KEY_SEARCH_SCAN_COUNT_BUDGET,
      max: rkp.REDIS_FUZZY_SEARCH_SCAN_COUNT_MAX,
      pageDefault: rkp.REDIS_SCAN_PAGE_SIZE_DEFAULT,
      pageMin: rkp.REDIS_SCAN_PAGE_SIZE_MIN,
      pageMax: rkp.REDIS_SCAN_PAGE_SIZE_MAX,
      pageOptions: [...rkp.REDIS_SCAN_PAGE_SIZE_OPTIONS],
    },
  };
}

// ---------------------------------------------------------------------------------- batch
const CHUNK_CASES = [[0], [1], [999], [1000], [1001], [2500], [7, 3], [6, 3], [0, 3], [5, 10], [2000, 1000]];

function batchSection() {
  const keyOf = (i) => `k${i}`;
  const chunks = CHUNK_CASES.map(([count, size]) => {
    const keys = Array.from({ length: count }, (_, i) => keyOf(i));
    const out = [...(size === undefined ? rkbatch.chunkRedisKeyRaws(keys) : rkbatch.chunkRedisKeyRaws(keys, size))];
    return { fn: "chunkRedisKeyRaws", count, size: size ?? null, lengths: out.map((c) => c.length), firsts: out.map((c) => c[0]) };
  });
  const info = (raw) => ({ key_display: raw, key_raw: raw, key_type: "string", ttl: -1 });
  const UNIQUE = [
    [[], []],
    [["a", "b"], []],
    [["a", "b"], ["a"]],
    [["a", "a", "b"], []],
    [["a", "b", "c"], ["a", "b", "c"]],
    [["a", "b", "a", "c", "b"], ["c"]],
    [["/w=="], ["wA=="]],
  ];
  const unique = UNIQUE.map(([keys, loaded]) => {
    const set = new Set(loaded);
    const out = rkbatch.collectUniqueRedisKeys(keys.map(info), set);
    return { fn: "collectUniqueRedisKeys", keys, loaded, unique: out.map((k) => k.key_raw), loadedAfter: [...set].sort() };
  });
  return { chunks, unique, size: rkbatch.REDIS_KEY_MUTATION_BATCH_SIZE };
}

// ----------------------------------------------------------------------------- infiniteScroll
const SCROLL_BASE = { enabled: true, hasMore: true, busy: false, loadedKeys: 1000, maxKeys: 5000, scrollTop: 800, clientHeight: 200, scrollHeight: 1050 };
const SCROLL_CASES = [
  [{}],
  [{ enabled: false }],
  [{ hasMore: false }],
  [{ busy: true }],
  [{ loadedKeys: 4999 }],
  [{ loadedKeys: 5000 }],
  [{ loadedKeys: 5001 }],
  [{ maxKeys: 0 }],
  [{ scrollTop: 749 }],
  [{ scrollTop: 750 }],
  [{ scrollTop: 751 }],
  [{ clientHeight: 0 }],
  [{ clientHeight: -10 }],
  [{ scrollTop: 0, clientHeight: 100, scrollHeight: 100 }],
  [{ scrollTop: 0, clientHeight: 100, scrollHeight: 150 }, 50],
  [{ scrollTop: 0, clientHeight: 100, scrollHeight: 250 }, 150],
  [{ scrollTop: 0, clientHeight: 100, scrollHeight: 251 }, 150],
  [{ scrollTop: 700 }, 150],
  [{ scrollTop: 700 }, 0],
  [{ scrollTop: 700 }, -50],
  [{ scrollTop: 850 }, 0],
  [{ scrollTop: 849 }, 0],
  [{ scrollTop: 850, busy: true }, 0],
  [{ scrollTop: 0, clientHeight: 90, scrollHeight: 90, loadedKeys: 1 }],
  [{ scrollTop: 0, clientHeight: 90, scrollHeight: 5000, loadedKeys: 1 }],
  [{ hasMore: false, busy: true, enabled: false }],
];

function infiniteScrollCases() {
  return SCROLL_CASES.map(([over, threshold]) => {
    const state = { ...SCROLL_BASE, ...over };
    const args = threshold === undefined ? [state] : [state, threshold];
    return { fn: "shouldLoadMoreRedisKeys", args, result: rki.shouldLoadMoreRedisKeys(...args) };
  });
}

// ------------------------------------------------------------------------------------- ttl
const COUNTDOWN_CASES = [
  [60, 10_000, 40_000], [5, 10_000, 20_000], [-1, 10_000, 20_000], [-2, 10_000, 20_000], [0, 10_000, 20_000], [30, 10_000, 5_000], [30, 10_000, 10_999], [30, 10_000, 11_000],
  [30, 10_000, 10_000], [1, 0, 999], [1, 0, 1000], [86_400, 0, 86_399_999], [86_400, 0, 86_400_000], [2, 1_700_000_000_123, 1_700_000_002_122], [2, 1_700_000_000_123, 1_700_000_002_123],
];
const DISPLAY_CASES = [[3, 10], [0, 10], [-1, 10], [-5, 10], [10, 10], [5, -1], [0, -1], [5, -2], [0, 0], [5, 0], [100, 3600], [2, 1]];
const EXPIRY_EDIT_CASES = [[3, 10], [0, 10], [0, 1], [-1, -1], [-2, -2], [0, 0], [50, 60], [5, -1]];
const FORMAT_VALUES = [-2, -1, 0, 1, 5, 30, 45, 59, 60, 61, 119, 120, 600, 3599, 3600, 3601, 3661, 7200, 7322, 43_200, 86_399, 86_400, 86_401, 90_061, 93_784, 172_800, 259_199, 604_800, 2_592_000, 31_536_000];
const BADGE_CASES = [[-1, -1], [-2, -2], [0, 0], [5, 0], [5, 3], [1, 0], [60, 60], [3599, 3599], [3600, 3600], [3601, 3601], [7200, 7200], [100_000, 99_999], [86_400, 86_400], [-1, 5], [10, -5], [-2, 5]];

function ttlSection() {
  const t = (key, options) => (options ? `${key}:${options.count}` : key);
  const script = sfcScript(RKB);
  const badgeText = evalSfcDeclaration(sfcDeclaration(script, "redisTtlBadgeText", RKB), "redisTtlBadgeText", { t, formatTtl: ttlf.formatTtl }, RKB);
  const badgeClass = evalSfcDeclaration(sfcDeclaration(script, "redisTtlBadgeClass", RKB), "redisTtlBadgeClass", {}, RKB);
  const tone = (cls) => (cls.includes("amber") ? "noExpiry" : cls.includes("red") ? "soon" : "normal");
  return {
    countdown: COUNTDOWN_CASES.map((args) => call(rar, "computeTtlCountdownValue", args)),
    display: DISPLAY_CASES.map((args) => call(rar, "computeDisplayTtl", args)),
    expiryEdit: EXPIRY_EDIT_CASES.map((args) => call(rar, "computeTtlForExpiryEdit", args)),
    format: FORMAT_VALUES.map((ttl) => ({ fn: "formatTtl", args: [ttl], result: orNull(ttlf.formatTtl(ttl, t)) })),
    badge: BADGE_CASES.map(([ttl, display]) => ({ ttl, display, text: orNull(badgeText(ttl, display)), tone: tone(badgeClass(ttl, display)) })),
  };
}


// ----------------------------------------------------------------------------------- tree
const b64 = (text) => Buffer.from(text, "utf8").toString("base64");
const tkey = (display, ttl = -1) => ({ key_display: display, key_raw: b64(display), key_type: "string", ttl, size: 0, value_preview: "" });

function seededKeys(seed, count, alphabet, separator, maxDepth) {
  let state = seed;
  const next = (n) => {
    state = (state * 1103515245 + 12345) & 0x7fffffff;
    return state % n;
  };
  const keys = [];
  for (let i = 0; i < count; i++) {
    const depth = 1 + next(maxDepth);
    const parts = [];
    for (let d = 0; d < depth; d++) parts.push(alphabet[next(alphabet.length)] + (next(3) === 0 ? String(next(12)) : ""));
    keys.push(parts.join(separator));
  }
  return keys;
}

const NUL = String.fromCharCode(0);
const TREE_HAND = [
  ["single", ":", ["only"]],
  ["nested", ":", ["a:b:c", "a:b:d", "a:e", "f", "a:b:c2"]],
  ["double-colon", ":", ["a::b", "a::c", "::lead", "trail::", "a:::b"]],
  ["trailing", ":", ["a:", "a:b", "b:", ":", "::"]],
  ["leading", ":", [":a", ":a:b", "x"]],
  ["glob-chars", ":", ["a*:b", "a?:c", "[x]:y", "a]:z", "*:*", "?"]],
  ["nul", ":", [`a${NUL}b:c`, "a:c", `a${NUL}:d`, `${NUL}:e`, `a${NUL}b:d`]],
  ["empty-segment", ":", ["a::b", "a:b", "a::", "a:"]],
  ["mixed-case", ":", ["Apple:x", "apple:x", "APPLE:y", "banana", "Banana", "b"]],
  ["digits", ":", ["k10", "k2", "k1", "k:10", "k:2", "k:1", "10:a", "9:a"]],
  ["slash", "/", ["a/b/c", "a/b", "a", "/root", "x/", "a//b"]],
  ["empty-separator", "", ["a:b", "a:c", "plain"]],
  ["multi-char-separator", "::", ["a::b", "a:b", "a::b::c", "c::"]],
  ["dot", ".", ["a.b.c", "a.b", "a", "..", "x."]],
  ["groups-vs-leaves", ":", ["z:a", "a", "m", "b:c", "A", "Z"]],
  ["same-label", ":", ["a:x", "b:x", "c:x", "a:y:x"]],
  ["punct", ":", ["_a", "-a", "~a", "a_b", "a-b", "a b", "a.b", "#a", "@a", "$a", "%a"]],
  ["dup-display-diff-raw", ":", ["a:b", "a:b "]],
];

function treeCorpus() {
  const cases = TREE_HAND.map(([name, separator, keys]) => ({ name, separator, keys }));
  const alphabets = [["a", "b", "c"], ["x", "Y", "z", "w"], ["user", "order", "item", "cart", "Session"], ["1", "2", "10", "20"]];
  const seps = [":", ":", "/", "::", ".", ":"];
  for (let i = 0; cases.length < 58; i++) {
    const separator = seps[i % seps.length];
    cases.push({ name: `seeded-${i}`, separator, keys: [...new Set(seededKeys(1000 + i * 37, 5 + ((i * 11) % 60), alphabets[i % alphabets.length], separator, 4))] });
  }
  cases.push({ name: "one-key", separator: ":", keys: ["k"] });
  const big = [];
  for (let i = 0; i < 5000; i++) big.push(`app:${i % 40}:${(i * 7919) % 97}:${i}`);
  cases.push({ name: "five-thousand", separator: ":", keys: big });
  return cases;
}

const treeRow = (row) => ({
  id: row.id,
  kind: row.node.kind,
  label: row.node.label,
  depth: row.depth,
  loadedLeafCount: row.node.kind === "group" ? row.node.loadedLeafCount : null,
});
const sortedIds = (ids) => [...ids].sort();
const ttlOf = (i) => (i % 3 === 0 ? -1 : i % 3 === 1 ? 100 + i : -2);

async function treeFixture() {
  const out = [];
  for (const c of treeCorpus()) {
    const db = c.name.length % 4;
    const keys = c.keys.map((k, i) => tkey(k, ttlOf(i)));
    const index = rkt.createRedisKeyTreeIndex(keys, db, c.separator);
    const groups = sortedIds(index.groupById.keys());
    const firstGroup = index.root.find((n) => n.kind === "group")?.id ?? null;
    const flatten = (idx, expanded) => rkt.flattenVisibleRedisKeyTree(idx.root, expanded).map(treeRow);
    const split = Math.ceil(keys.length / 2);
    const paged = rkt.createRedisKeyTreeIndex(keys.slice(0, split), db, c.separator);
    const { addedGroupIds } = rkt.appendRedisKeysToTreeIndex(paged, keys.slice(split), db, c.separator);
    const configs = [
      { flatRows: false, expandAll: true, expandedGroupIds: [] },
      { flatRows: false, expandAll: false, expandedGroupIds: firstGroup ? [firstGroup] : [] },
      { flatRows: true, expandAll: false, expandedGroupIds: [] },
      { flatRows: false, expandAll: true, expandedGroupIds: [], noExpiryOnly: true },
      { flatRows: true, expandAll: false, expandedGroupIds: [], noExpiryOnly: true },
      { flatRows: false, expandAll: false, expandedGroupIds: [], noExpiryOnly: true },
    ];
    const snapshots = [];
    for (const config of configs) {
      const snap = await rkt.buildRedisKeySnapshotCooperatively([keys], { db, separator: c.separator, flatRows: config.flatRows, expandAll: config.expandAll, expandedGroupIds: new Set(config.expandedGroupIds), noExpiryOnly: config.noExpiryOnly ?? false }, { workChunkSize: 7 });
      snapshots.push({ config: { ...config, noExpiryOnly: config.noExpiryOnly ?? false }, rows: snap.visibleRows.map(treeRow), filteredKeyCount: snap.filteredKeyCount, expanded: sortedIds(snap.expandedGroupIds) });
    }
    out.push({
      name: c.name,
      db,
      separator: c.separator,
      keys: keys.map((k) => ({ display: k.key_display, raw: k.key_raw, ttl: k.ttl })),
      groups,
      collapsed: flatten(index, new Set()),
      expanded: flatten(index, new Set(groups)),
      oneGroup: firstGroup,
      one: firstGroup ? flatten(index, new Set([firstGroup])) : null,
      groupRaws: Object.fromEntries(groups.map((id) => [id, rkt.collectRedisGroupKeyRaws(index.groupById.get(id))])),
      paged: { split, expanded: flatten(paged, new Set(sortedIds(paged.groupById.keys()))), added: sortedIds(addedGroupIds) },
      copy: keys.slice(0, 3).map((k) => rkt.redisKeyNameCopyText(index.leafByKeyRaw.get(k.key_raw))),
      snapshots,
    });
  }
  return out;
}

// ------------------------------------------------------------------------- history and templates
const HISTORY_STORAGE_KEY = "dbx-redis-key-search-history";
const CONN = "connection";
const NBSP = String.fromCharCode(0xa0);
const BOM = String.fromCharCode(0xfeff);
const NEL = String.fromCharCode(0x85);
const SOH = String.fromCharCode(1);

const rem = (value, connection = CONN, db = 0) => ["remember", connection, db, value];
const fgt = (value, connection = CONN, db = 0) => ["forget", connection, db, value];
const lod = (query = "", connection = CONN, db = 0) => ["load", connection, db, query];

const hist = (name, initial, ...ops) => ({ name, initial, ops });
const storedHistory = (scopes, extra = {}) => JSON.stringify({ version: 1, scopes, ...extra });
const numbered = (n, prefix = "p") => Array.from({ length: n }, (_, i) => `${prefix}${i}`);

const HISTORY_SCENARIOS = [
  // The six cases of RedisKeyBrowser.searchHistory.spec.ts that touch the history (the menu cases are view tests).
  hist("spec: remembers a submitted pattern", null, rem("monitor:job:*"), lod()),
  hist("spec: keeps earlier patterns after other searches", null, rem("queue_update"), rem("insert"), lod()),
  hist("spec: forgets one entry", null, rem("cache:*"), rem("user:*"), fgt("user:*"), lod()),
  hist("spec: scoped by connection and db", null, rem("db0:*", CONN, 0), rem("db1:*", CONN, 1), rem("other:*", "other", 0), lod("", CONN, 0), lod("", CONN, 1), lod("", "other", 0)),
  hist("spec: legacy entry is listed", null, rem("legacy:*"), lod()),
  hist("spec: empty submissions are not remembered", null, rem("   "), lod(), fgt("noop"), lod()),
  // hand cases
  hist("cap: 21 remembers keep 20 newest", null, ...numbered(21).map((v) => rem(v)), lod(), lod("p1")),
  hist("cap: a case-different repeat moves up without growing", null, ...numbered(20).map((v) => rem(v)), rem("P5"), lod()),
  hist("dup: case-different repeats keep the newest spelling", null, rem("Foo"), rem("foo"), rem("FOO"), lod()),
  hist("dup: trimmed before comparing", null, rem("foo"), rem("  foo  "), rem("\tbar\n"), lod()),
  hist("dup: an older entry moves to the front", null, rem("a"), rem("b"), rem("c"), rem("a"), lod()),
  hist("trim: no-break space and BOM are whitespace", null, rem(`${NBSP}x${NBSP}`), rem(`${BOM}y${BOM}`), lod()),
  hist("trim: NEL is not whitespace for JS", null, rem(`${NEL}z${NEL}`), lod()),
  hist("trim: whitespace only is a no-op", null, rem(` ${NBSP}\t`), rem(""), lod()),
  hist("forget: to empty drops the scope", null, rem("only"), fgt("ONLY"), lod()),
  hist("forget: dropping a scope keeps the order of the others", null, rem("a", "c1", 0), rem("b", "c2", 0), rem("c", "c3", 0), fgt("b", "c2", 0), lod("", "c1", 0), lod("", "c2", 0), lod("", "c3", 0)),
  hist("forget: absent value changes nothing", null, rem("a"), rem("b"), fgt("zzz"), lod()),
  hist("forget: absent scope on a valid store", storedHistory({ [`x${SOH}1`]: ["k"] }), fgt("a"), lod("", "x", 1)),
  hist("forget: blank value is a no-op", null, rem("a"), fgt("  "), lod()),
  hist("forget: trimmed and case-insensitive", null, rem("Alpha"), rem("beta"), fgt("  ALPHA  "), lod()),
  hist("query: empty and blank list everything", null, rem("alpha"), rem("beta"), lod(""), lod("   ")),
  hist("query: case-insensitive contains", null, rem("User:*"), rem("order:*"), rem("sessions"), lod("USER"), lod("er"), lod("zz")),
  hist("query: trimmed", null, rem("alpha"), rem("beta"), lod("  ALP  "), lod(`${NBSP}bet${NBSP}`)),
  hist("query: glob characters are literal", null, rem("a*b"), rem("a?b"), rem("[x]"), lod("a*"), lod("?"), lod("[x"), lod("\\")),
  hist("query: non-ASCII case folding", null, rem("Ünï"), rem("İstanbul"), rem("STRASSE"), rem("日本語"), lod("ünï"), lod("i̇"), lod("strasse"), lod("本")),
  hist("scope: separator character in the connection id", null, rem("x", `a${SOH}b`, 0), rem("y", "a", 1), lod("", `a${SOH}b`, 0), lod("", "a", 1), lod("", `a${SOH}b`, 1)),
  hist("scope: empty connection id and large db", null, rem("x", "", 0), rem("y", "", 15), lod("", "", 0), lod("", "", 15)),
  hist("scope: same text in two scopes", null, rem("same", "c", 0), rem("same", "c", 1), fgt("same", "c", 0), lod("", "c", 0), lod("", "c", 1)),
  hist("stored: entries are returned as stored, not normalized", storedHistory({ [`${CONN}${SOH}0`]: [" a ", "A", "", "b"] }), lod(), lod("a")),
  hist("stored: remembering normalizes the older entries", storedHistory({ [`${CONN}${SOH}0`]: [" a ", "A", "", "b"] }), rem("c"), lod()),
  hist("stored: more than 20 entries load as 20", storedHistory({ [`${CONN}${SOH}0`]: numbered(25) }), lod(), lod("p2"), rem("new"), lod()),
  hist("stored: other scopes survive a write, extra fields do not", storedHistory({ [`x${SOH}1`]: ["k"] }, { extra: true }), rem("a"), lod("", "x", 1)),
  hist("corrupt: not JSON", "{", lod(), rem("a"), lod()),
  hist("corrupt: JSON null", "null", lod(), fgt("a"), lod()),
  hist("corrupt: an array", "[]", lod(), rem("a"), lod()),
  hist("corrupt: a number", "42", lod(), rem("a"), lod()),
  hist("corrupt: a string", JSON.stringify("text"), lod(), rem("a"), lod()),
  hist("corrupt: version 2", JSON.stringify({ version: 2, scopes: { [`${CONN}${SOH}0`]: ["old"] } }), lod(), rem("a"), lod()),
  hist("corrupt: version is a string", JSON.stringify({ version: "1", scopes: {} }), lod(), rem("a"), lod()),
  hist("corrupt: no scopes", JSON.stringify({ version: 1 }), lod(), rem("a"), lod()),
  hist("corrupt: scopes null", JSON.stringify({ version: 1, scopes: null }), lod(), rem("a"), lod()),
  hist("corrupt: read-only use leaves the stored text alone", "{", lod(), rem("   "), fgt(""), lod()),
];

function historySection() {
  const storage = installLocalStorage();
  const scenarios = HISTORY_SCENARIOS.map(({ name, initial, ops }) => {
    storage.clear();
    if (initial !== null) storage.setItem(HISTORY_STORAGE_KEY, initial);
    const recorded = ops.map(([op, connection, db, arg]) => {
      const scope = { connectionId: connection, db };
      const fn = { remember: rkh.rememberRedisKeySearchHistory, forget: rkh.forgetRedisKeySearchHistory, load: rkh.loadRedisKeySearchHistory }[op];
      return { op, connection, db, arg, result: fn(scope, arg) };
    });
    let final = null;
    try {
      final = JSON.parse(storage.getItem(HISTORY_STORAGE_KEY) ?? "null");
    } catch {
      final = null;
    }
    return { name, initial, ops: recorded, final };
  });
  storage.clear();
  return {
    max: 20,
    scopeKey: [[CONN, 0], ["a", 12], ["", 0], [`a${SOH}b`, 3]].map(([connectionId, db]) => ({ connectionId, db, result: rkh.redisKeySearchHistoryScopeKey({ connectionId, db }) })),
    scenarios,
  };
}

const TEMPLATE_NORMALIZE = [
  "user:{$id}\r\nsession:{$token}\r\n",
  "a\r\n\r\nb\n\n\nc\r\nc\n",
  "  padded  \n\ttabbed\t\n",
  "",
  "\n\n\r\n",
  "no newline",
  "lone\rcarriage\rreturns",
  `${NBSP}nbsp${NBSP}\n${BOM}bom${BOM}\n${NEL}nel${NEL}`,
  "user:*\nUser:*\nuser:*",
  "日本:{$語}\n  日本:{$語}  ",
  ["a", "b", "a", " a ", ""],
  ["  user:{$id}  ", "", "v3:adui:{$positionID}", "user:{$id}", "  "],
  [1, "ok", null, true, { a: 1 }, ["nested"], "ok"],
  ["line\nbreak", "x\r\ny"],
  [],
  [""],
  null,
  42,
  true,
  { 0: "a" },
];
const TEMPLATE_RESOLVE = [
  [["conn:a"], ["global:a", "global:b"]],
  [[], ["global:a"]],
  [null, ["global:a"]],
  [["  ", ""], ["global:a"]],
  [null, null],
  [["conn:a", "conn:a", " conn:b "], ["global:a"]],
  [[1, "x"], ["g"]],
  [["a"], null],
  [[], []],
  [["x"], ["x"]],
];
const TEMPLATE_FILTER = [
  [["v3:adui:{$positionID}", "v4:adui:creative_feed:{$arg1}", "cache:session"], ""],
  [["v3:adui:{$positionID}", "v4:adui:creative_feed:{$arg1}", "cache:session"], "  "],
  [["v3:adui:{$positionID}", "v4:adui:creative_feed:{$arg1}", "cache:session"], "ADUI"],
  [["v3:adui:{$positionID}", "v4:adui:creative_feed:{$arg1}", "cache:session"], " Session "],
  [["a*", "b?"], "a*"],
  [["a*", "b?"], "?"],
  [["user:{$id}"], "{$ID"],
  [[], "x"],
  [["Ünï:{$x}", "İ:{$y}"], "ünï"],
  [["a", "b"], `${NBSP}a${NBSP}`],
];

function templatesSection() {
  return {
    normalize: TEMPLATE_NORMALIZE.map((input) => call(rkm, "normalizeRedisKeyTemplates", [input])),
    resolve: TEMPLATE_RESOLVE.map((args) => call(rkm, "resolveRedisKeyTemplates", args)),
    filter: TEMPLATE_FILTER.map((args) => call(rkm, "filterRedisKeyTemplates", args)),
    textarea: [[["a", "b"]], [undefined], [[" x ", "x", ""]], [null]].map((args) => call(rkm, "redisKeyTemplatesToTextarea", args)),
  };
}

// ------------------------------------------------------------------------------------ createKeyHelp
const HELP_NAMES = ["string", "hash", "list", "set", "zset", "stream", "json", " ZSET ", " JSON ", "String", "Zset", "\tlist\n", "bitmap", "", " ", "stre am", "sorted set", "JSON\u00a0"];
const HELP_FOCUS = [
  [true, true],
  [false, true],
  [true, false],
  [false, false],
];

function createKeyHelpSection() {
  return {
    help: HELP_NAMES.map((name) => call(rckh, "getRedisCreateKeyTypeHelp", [name])),
    onOpen: HELP_NAMES.map((name) => call(rckh, "redisCreateKeyTypeHelpOptionOnOpen", [name])),
    focus: HELP_FOCUS.map(([openedByArrow, keyboardNavigating]) => call(rckh, "shouldActivateRedisCreateKeyTypeHelpOnFocus", [{ openedByArrow, keyboardNavigating }])),
    types: rckh.REDIS_CREATE_KEY_TYPE_VALUES,
  };
}

// ------------------------------------------------------------------------------------ expiry
const TTL_INPUTS = ["", " ", "0", "00", "01", "1", "9", "10", "-1", "+5", "1.5", "1e3", "0x10", "1seconds", " 60 ", " 5 ", "60\n", "\t7\t", "9007199254740991", "9007199254740992", "99999999999999999999", "٣", "１２", " 42 "];
const MODE_TTLS = [-2, -1, 0, 1, 60, 3600];

// A wall-clock date is `[y, mo, d, h, mi, s]`; `nowOffsetMs` places `now` relative to the instant it names, so the
// case holds in every time zone (the instant moves with the zone, the offset does not).
const VALIDATE_CASES = [
  { mode: "none", ttl: "", date: null },
  { mode: "none", ttl: "abc", date: null },
  { mode: "ttl", ttl: "0", date: null },
  { mode: "ttl", ttl: "", date: null },
  { mode: "ttl", ttl: " 60 ", date: null },
  { mode: "ttl", ttl: "9007199254740992", date: null },
  { mode: "at", ttl: "", date: null },
  { mode: "at", ttl: "junk", date: null },
  ...[-1000, -1, 0, 1, 999, 1000, 86_400_000].map((nowOffsetMs) => ({ mode: "at", ttl: "", date: [2024, 2, 29, 12, 0, 1], nowOffsetMs })),
  { mode: "at", ttl: "", date: [2024, 2, 29, 11, 59, 59], nowOffsetMs: -2000 },
  { mode: "at", ttl: "", date: [2030, 12, 31, 23, 59, 59], nowOffsetMs: -1 },
  { mode: "ttl", ttl: "60", date: [2024, 2, 29, 11, 59, 59], nowOffsetMs: 5000 },
];

function validateCases() {
  return VALIDATE_CASES.map((c) => {
    const at = c.date ? new intlDate.CalendarDateTime(...c.date) : null;
    // `calendarDateTimeToUnixSeconds` reads the machine zone; the fixture stays zone-independent.
    const seconds = at ? dtp.calendarDateTimeToUnixSeconds(at) : 0;
    const now = seconds * 1000 + (c.nowOffsetMs ?? 0);
    const out = re.validateRedisExpiry(c.mode, c.ttl, at, now);
    const result = out.valid ? { valid: true, mode: out.policy.mode, ttl: out.policy.ttl ?? null, atIsDate: out.policy.mode === "at" ? out.policy.expireAt === seconds : null } : { valid: false, reason: out.reason };
    return { ...c, nowOffsetMs: c.nowOffsetMs ?? 0, result };
  });
}

const POLICIES = {
  none: { mode: "none" },
  ttl: { mode: "ttl", ttl: 3600 },
  at: { mode: "at", expireAt: 1_735_689_600 },
};
const keysOf = (n) => Array.from({ length: n }, (_, i) => `k${i}`);
// `missing`: raws the server reports as not updated; `throwOnCall`: 1-based calls that reject.
const BATCH_SCENARIOS = [
  { name: "empty", keys: [], policy: "none" },
  { name: "one", keys: keysOf(1), policy: "ttl" },
  { name: "1000", keys: keysOf(1000), policy: "none" },
  { name: "1001", keys: keysOf(1001), policy: "at" },
  { name: "2500", keys: keysOf(2500), policy: "ttl" },
  { name: "2501", keys: keysOf(2501), policy: "none" },
  { name: "duplicates", keys: ["a", "b", "a", "c", "b", "a"], policy: "ttl" },
  { name: "duplicates across chunks", keys: [...keysOf(1000), "k0", "k999", "extra"], policy: "none" },
  { name: "missing", keys: ["a", "b", "c"], policy: "ttl", missing: ["b"] },
  { name: "missing in two chunks", keys: keysOf(1500), policy: "at", missing: ["k3", "k1200"] },
  { name: "throwing first chunk", keys: keysOf(2500), policy: "ttl", throwOnCall: [1] },
  { name: "throwing middle chunk", keys: keysOf(2500), policy: "none", throwOnCall: [2] },
  { name: "throwing last chunk", keys: keysOf(2500), policy: "at", throwOnCall: [3] },
  { name: "every chunk throws", keys: keysOf(2001), policy: "ttl", throwOnCall: [1, 2, 3] },
];

async function batchScenario(s) {
  const calls = [];
  const missing = new Set(s.missing ?? []);
  const run = async (kind, value, batch) => {
    calls.push({ kind, value, length: batch.length, first: batch[0] ?? null, last: batch.at(-1) ?? null });
    if ((s.throwOnCall ?? []).includes(calls.length)) throw new Error(`boom ${calls.length}`);
    const gone = batch.filter((k) => missing.has(k));
    return { applied: batch.length - gone.length, missing_key_raws: gone };
  };
  const transport = {
    setKeysTtl: (_c, _d, batch, ttl) => run("ttl", ttl, batch),
    setKeysExpireAt: (_c, _d, batch, at) => run("expireAt", at, batch),
  };
  const summary = await re.applyRedisBatchExpiryPolicy(transport, "connection", 3, s.keys, POLICIES[s.policy]);
  return { ...s, calls, summary: { applied: summary.applied, failed: summary.failedKeyRaws, errors: summary.errors } };
}

async function expirySection() {
  return {
    parse: TTL_INPUTS.map((input) => call(re, "parseRedisTtl", [input])),
    mode: MODE_TTLS.map((ttl) => call(re, "redisExpiryModeForTtl", [ttl])),
    validate: validateCases(),
    policies: POLICIES,
    batch: await Promise.all(BATCH_SCENARIOS.map(batchScenario)),
  };
}

export async function buildFixture() {
  return {
    generatedBy: SCRIPT,
    alias: {
      harvest: await buildHarvest(),
      normalize: NORMALIZE_INPUTS.map((input) => record("normalizeRedisDatabaseAliases", [input])),
      alias: ALIAS_CASES.map((args) => record("redisDatabaseAlias", args)),
      label: LABEL_CASES.map((args) => record("redisDatabaseLabel", args)),
    },
    keyPattern: { harvest: await buildHarvest(RKP_SPEC), ...keyPatternSection() },
    batch: batchSection(),
    infiniteScroll: { harvest: await buildHarvest(RKI_SPEC), cases: infiniteScrollCases() },
    ttl: { harvest: await buildHarvest(RAR_SPEC), ...ttlSection() },
    tree: await treeFixture(),
    history: historySection(),
    createKeyHelp: { harvest: await buildHarvest(RCKH_SPEC), ...createKeyHelpSection() },
    expiry: await expirySection(),
    templates: { harvest: await buildHarvest(RKM_SPEC), ...templatesSection() },
    sourceHashes: {
      [RDA]: sha256(readFileSync(join(SRC, RDA), "utf8")),
      [RDA_SPEC]: sha256(readFileSync(join(SRC, RDA_SPEC), "utf8")),
      ...Object.fromEntries([RKP, RKP_SPEC, RKBATCH, RKI, RKI_SPEC, RAR, RAR_SPEC, TTLF, RKB, RKT, RKH, RKM, RKM_SPEC, RCKH, RCKH_SPEC, RE, RE_SPEC].map((path) => [path, sha256(readFileSync(join(SRC, path), "utf8"))])),
    },
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("redis-parity.mjs");
if (isMain) writeOrCheck(OUTPUT, await buildFixture(), SCRIPT);
