#!/usr/bin/env node
// Records how Vue's Redis console helpers behave, as replayable cases for the GPUI port
// (crates/dbx-gpui/tests/redis_console_tables.rs and redis_docs.rs; plan
// docs/superpowers/plans/2026-11-24-gpui-p5-4-redis-console.md Task 2), and generates the Rust tables
// crates/dbx-gpui/src/redis/console_tables_generated.rs. Later P5.4 tasks append their own sections.
// Paths are relative to apps/desktop/src:
//
// - Section `commandTable`: lib/redis/redisCommandTable.ts. `entries` is the whole `REDIS_COMMAND_TABLE`
//   (upper-case name, arity, group, safety after `commandTableSafety`); `resolve` holds 120
//   `resolveRedisCommandSpec` calls; `firstArgv` and `mutating` hold the private `firstRedisArgvUpper`
//   (compiled verbatim from the source text) and `isRedisMutatingCommand` over 80 lines;
//   `nonMutatingBlocked` is the private `NON_MUTATING_BLOCKED` set.
// - Section `safety`: lib/redis/redisCommandSafety.ts (`classifyRedisCommandSafety` over 60 commands,
//   `firstRedisCommandToken`, the private sets in `sets`), lib/redis/redisMonitor.ts
//   (`isRedisMonitorCommand`), and `batchVerdict`: the batch loop of useSqlExecution.ts (re-stated here,
//   its source text hashed in `sourceHashes`) over 20 batches.
// - Section `docs`: lib/redis/redisCommandDocs.ts (`parseRedisCommandDocumentation`,
//   `parseRedisCommandCatalog`, `mergeRedisCommandDocumentation`) over the inputs of
//   stores/__tests__/connectionStore.completion.spec.ts (the five Redis cases; the spec needs the whole
//   Pinia store, so its inputs are re-stated and its text hashed) and hand shapes: RESP2 alternating
//   arrays, RESP3 `{key, value}` entries, nested arguments, both begin-search and find-keys kinds,
//   subcommand maps, legacy COMMAND rows, a cluster node map.
// - Section `completion`: the cache constants of connectionStore.ts (read from its source) and the binary
//   key display filter (the source regex, run over 30 displays).
//
// - Section `session` (P5.4 Task 1): lib/redis/redisCommandSession.ts (`nextRedisCommandDb`,
//   `isRedisClearScreenCommand`, the key text/raw twins) over the cases of redisCommandSession.spec.ts
//   (its inputs, re-stated; the text hashed in `session.specHash`) and 20+ hand cases per function.
// - Section `format` (P5.4 Task 1): lib/redis/redisValuePresentation.ts `formatRedisStringValue`,
//   `formatRedisCommandResult`, `formatRedisConsoleValue` over 50+ values (`text` is a string value; `json`
//   is the source of the value the Rust replay parses).
//
// - Section `queryResult` (P5.4 Task 4): lib/redis/redisQueryResult.ts `redisCommandResultToQueryResult` over
//   the 7 cases of redisQueryResult.spec.ts (re-stated; the text hashed in `queryResult.specHash`) and hand
//   cases (HGETALL odd and map entries, all eight WITHSCORES heads, keys holding WITHSCORES, cluster INFO
//   pairs, non-string pairs, nested arrays, scalars, elapsed rounding). `valueJson` is the reply's source.
//
// - Section `monitor` (P5.4 Task 5): lib/redis/redisMonitor.ts `REDIS_MONITOR_MAX_ROWS`, `isRedisMonitorCommand`
//   over 20 inputs and the row cut `message.slice(0, 16384)` over 10 messages described as
//   { prefix, count, suffix } (the message is prefix repeated count times, then suffix). `vueUnits` is the
//   length of Vue's cut and `vueLoneSurrogate` says it ends in half a pair (Rust drops that half: gap row).
//
// Everything is JSON-safe: `undefined` is dropped from objects (a Rust replay reads a missing key as None).
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/redis-console-parity.mjs [--check]
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { compactJson } from "./compact-json.mjs";
import { ROOT, SRC, evalSfcDeclaration, importVue, sfcDeclaration, sfcScript, sha256 } from "./parity-harness.mjs";
import { readCurrent } from "./check-source.mjs";
import { completionSections } from "./redis-console-completion-cases.mjs";
import { plain } from "./spec-harvest.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/redis-console-parity.json");
export const TABLES = join(ROOT, "crates/dbx-gpui/src/redis/console_tables_generated.rs");
const SCRIPT = "scripts/gpui/redis-console-parity.mjs";
const RCT = "lib/redis/redisCommandTable.ts";
const RCS = "lib/redis/redisCommandSafety.ts";
const RMO = "lib/redis/redisMonitor.ts";
const RCD = "lib/redis/redisCommandDocs.ts";
const USE = "composables/useSqlExecution.ts";
const CS = "stores/connectionStore.ts";
const CS_SPEC = "stores/__tests__/connectionStore.completion.spec.ts";

const read = (path) => readFileSync(join(SRC, path), "utf8");
const orNull = (value) => (value === undefined ? null : plain(value));

const table = (await importVue(RCT)).REDIS_COMMAND_TABLE;
const { resolveRedisCommandSpec, isRedisMutatingCommand } = await importVue(RCT);
const { classifyRedisCommandSafety, firstRedisCommandToken } = await importVue(RCS);
const { isRedisMonitorCommand } = await importVue(RMO);
const docsMod = await importVue(RCD);
const RSE = "lib/redis/redisCommandSession.ts";
const RSE_SPEC = "lib/redis/redisCommandSession.spec.ts";
const RVP = "lib/redis/redisValuePresentation.ts";
const sessionMod = await importVue(RSE);
const presentationMod = await importVue(RVP);

const tableText = read(RCT);
const safetyText = read(RCS);
const setOf = (text, name, label) => [...evalSfcDeclaration(sfcDeclaration(text, name, label), name, {}, label)];
const SETS = Object.fromEntries(["BLOCKED_COMMANDS", "CONFIRM_COMMANDS", "WRITE_COMMANDS", "ALLOWED_COMMANDS"].map((name) => [name, setOf(safetyText, name, RCS)]));
const NON_MUTATING_BLOCKED = setOf(tableText, "NON_MUTATING_BLOCKED", RCT);
const firstRedisArgvUpper = evalSfcDeclaration(sfcDeclaration(tableText, "firstRedisArgvUpper", RCT), "firstRedisArgvUpper", {}, RCT);

// ---------------------------------------------------------------------------- commandTable
const ENTRIES = Object.entries(table)
  .map(([name, spec]) => [name, spec.arity, spec.group, spec.safety])
  .sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
const MAIN_NAMES = ENTRIES.filter(([name]) => !name.includes(" ")).map(([name]) => name);
const SUB_NAMES = ENTRIES.filter(([name]) => name.includes(" ")).map(([name]) => name);

function resolveCases() {
  const argvs = [];
  const every = (names, count) => names.filter((_, i) => i % Math.max(1, Math.floor(names.length / count)) === 0).slice(0, count);
  for (const name of every(MAIN_NAMES, 40)) argvs.push([name]);
  for (const name of every(SUB_NAMES, 30)) argvs.push(name.split(" "));
  argvs.push(["get"], ["Get"], ["config", "get"], ["config", "GET"], ["CONFIG", "get"], ["set", "k", "v"], ["xgroup", "create", "s", "g"], ["json.get"], ["Client", "List"], ["memory", "usage"]);
  argvs.push(["NOPE"], ["FOO", "BAR"], [""], ["", ""], ["GET", ""], ["CONFIG", ""], ["CLUSTER"], ["CLUSTER", "NOPE"], ["XGROUP", "NOPE"], ["XGROUP"]);
  argvs.push(["CONFIG", "NOSUCH"], ["XGROUP", "BOGUS", "x"], ["CLIENT", "ZZZ"], ["GET", "key"], ["SET", "k"], ["DEL", "a", "b"], ["OBJECT", "NOPE"], ["MEMORY", "NOPE"], ["SCRIPT", "NOPE"], ["PUBSUB", "NOPE"]);
  argvs.push([], ["GET", "k", "extra"], ["CONFIG", "GET", "*"], ["XGROUP", "CREATE", "s", "g", "$"]);
  for (let i = 0; argvs.length < 120; i++) argvs.push(MAIN_NAMES[(i * 7 + 3) % MAIN_NAMES.length].split(" "));
  return argvs.slice(0, 120).map((argv) => ({ argv, result: orNull(resolveRedisCommandSpec(argv)) }));
}

const MUTATING_LINES = [
  "SET k v", "set k v", "Set k v", '"SET" k v', "'set' k v", "\\SET k v", "  SET k v", "\tDEL a", "DEL a b", "UNLINK a", "GET k", "get k", "MGET a b", "KEYS *", "keys *", "FLUSHALL", "FLUSHDB",
  "flushall async", "BGSAVE", "SAVE", "SHUTDOWN", "SHUTDOWN NOSAVE", "REPLICAOF no one", "SLAVEOF host 6379", "MIGRATE h 1 k 0 1", "EVAL \"return 1\" 0", "EVALSHA abc 0", "SCRIPT FLUSH", "MODULE LIST",
  "CONFIG GET *", "CONFIG SET maxmemory 1", "config set maxmemory 1", "CONFIG REWRITE", "XGROUP CREATE s g $", "XGROUP DESTROY s g", "XGROUP", "CLIENT SETNAME x", "CLIENT LIST", "CLIENT KILL id 1",
  "OBJECT ENCODING k", "MEMORY USAGE k", "COMMAND DOCS", "COMMAND", "INFO", "PING", "DBSIZE", "SCAN 0", "TYPE k", "TTL k", "EXPIRE k 10", "PERSIST k", "RENAME a b", "RENAMENX a b", "MOVE k 1", "COPY a b",
  "HSET h f v", "HGETALL h", "LPUSH l a", "LRANGE l 0 -1", "SADD s a", "SMEMBERS s", "ZADD z 1 a", "ZRANGE z 0 -1", "XADD s * f v", "XRANGE s - +", "GETSET k v", "GETDEL k", "GETEX k", "APPEND k v",
  "INCR n", "DECRBY n 2", "JSON.SET k $ 1", "JSON.GET k", "FT.SEARCH idx q", "FT.CREATE idx", "BF.ADD f a", "BF.EXISTS f a", "NOSUCHCMD a", "", "   ", '""', '"', "'", '"SET k v', "\"SE\\T\" k v", "MONITOR", "SELECT 1", "PUBLISH c m",
];

function mutatingLines() {
  const lines = [...MUTATING_LINES];
  for (let i = 0; lines.length < 80; i++) lines.push(`${MAIN_NAMES[(i * 11 + 5) % MAIN_NAMES.length].toLowerCase()} a b`);
  return lines;
}

function commandTable() {
  const lines = mutatingLines();
  const argvLines = [...lines, "  \"config\" 'get' x", "CONFIG\tGET", "SET\u00a0k v", "\ufeffSET k v", "a\\ b c", "'a b' c d", "\"a\\\"b\" c", "X Y Z W"];
  return {
    entries: ENTRIES,
    resolve: resolveCases(),
    firstArgv: argvLines.map((line) => ({ line, result: firstRedisArgvUpper(line) })),
    mutating: lines.map((line) => ({ line, result: isRedisMutatingCommand(line) })),
    nonMutatingBlocked: NON_MUTATING_BLOCKED,
  };
}

// ---------------------------------------------------------------------------- safety
const TOKEN_COMMANDS = [
  "GET k", "get k", "  get k", "\tget k", "\ngget", '"GET" k', "'get' k", '"get k', "'get", '"', "'", "\\GET k", "G\\ET k", "G\\\\ET", "ge\\", "\\", "a\\\"b", '"a\\"b" c', "\ufeffget k", "\ufeff \ufeffget", "get\ufeffk", "get\u00a0k",
  "\u0085get k", "get\u0085k", "\u2028get", "\u3000get k", "json.get k $", "FT.SEARCH i q", "", "   ", "é k", "ß x", "\"\" x", "'' x", "get;", "get\nset",
];

const MONITOR_COMMANDS = [
  "MONITOR", "monitor", "Monitor", " MONITOR ", "MONITOR;", "MONITOR ;", " MONITOR ; ", "MONITOR;;", "MONITOR extra", "MONITOR; FLUSHALL", "MONITORX", "XMONITOR", "MONITOR\n", "\ufeffMONITOR", "MONITOR\u00a0;", "", "monitor;\n", "MONITOR\u0085",
];

function classifyCommands() {
  const picks = [];
  for (const set of Object.values(SETS)) picks.push(set[0], set[set.length - 1], set[Math.floor(set.length / 2)]);
  picks.push("get", "GET");
  const lines = [...picks, ...picks.slice(0, 6).map((name) => `${name.toLowerCase()} k`)];
  lines.push('"GET" k', "'get' k", "G\\ET k", " GET k", "\tSET k v", "\ufeffGET k", "MONITOR", " MONITOR; ", "MONITOR extra", "MONITOR; FLUSHALL", "SELECT 1", "", "   ", "GETSET k v", "GETDEL k", "GETEX k", "XGROUP CREATE s g $", "CLIENT LIST", "COMMAND DOCS", "FLUSHDB", "DEL k", "UNKNOWNCMD", "\u0085GET k");
  for (let i = 0; lines.length < 60; i++) lines.push(`${SETS.ALLOWED_COMMANDS[(i * 13 + 2) % SETS.ALLOWED_COMMANDS.length]} a`);
  return lines.slice(0, 60);
}

// useSqlExecution.ts: the Redis branch of the run path, re-stated; its source text is hashed below.
function batchVerdictOf(sql) {
  const commands = sql
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
  let highestSafety = "allowed";
  for (const cmd of commands) {
    const safety = classifyRedisCommandSafety(cmd);
    if (safety === "blocked") {
      highestSafety = "blocked";
      break;
    }
    if (safety === "confirm") {
      highestSafety = "confirm";
    }
  }
  return highestSafety;
}

const BATCHES = [
  "GET a", "GET a\nGET b", "SET a 1", "SET a 1\nGET a", "DEL a", "DEL a\nSET b 2", "DEL a\nKEYS *", "KEYS *\nDEL a", "FLUSHALL", "FLUSHDB", "FLUSHDB\nGET a", "\n\n  \nGET a\n\n", "", "   \n  ", "GET a\r\nDEL b\r\n",
  "SELECT 1", "GET a\nNOSUCH", "MONITOR", "DEL a\nMONITOR", "UNLINK a\nPFMERGE d s", "GETDEL k", "GETSET k v\nGET k", "  del a  \n  get b  ", "\ufeffDEL a", "DEL a\n\u00a0\nGET b", "EVAL 'x' 0\nDEL a", "# comment\nGET a",
];

function safety() {
  const useText = read(USE);
  const start = useText.indexOf("const commands = sql");
  const end = useText.indexOf('if (highestSafety === "blocked")', start);
  if (start < 0 || end < 0) throw new Error(`${USE}: the Redis batch loop moved`);
  const loop = useText.slice(start, end);
  for (const needle of [".split(\"\\n\")", ".map((line) => line.trim())", ".filter((line) => line.length > 0)", 'safety === "blocked"', 'highestSafety = "confirm"']) {
    if (!loop.includes(needle)) throw new Error(`${USE}: the Redis batch loop no longer contains ${needle}`);
  }
  // The sets as the Vue classifier sees them: each member classifies as its own set, by precedence.
  for (const [name, expected] of [["BLOCKED_COMMANDS", "blocked"], ["CONFIRM_COMMANDS", "confirm"], ["WRITE_COMMANDS", "write"], ["ALLOWED_COMMANDS", "allowed"]]) {
    for (const member of SETS[name]) {
      const rank = ["BLOCKED_COMMANDS", "CONFIRM_COMMANDS", "WRITE_COMMANDS", "ALLOWED_COMMANDS"];
      const higher = rank.slice(0, rank.indexOf(name)).some((other) => SETS[other].includes(member));
      if (!higher && !member.includes(" ") && classifyRedisCommandSafety(member) !== expected) throw new Error(`${RCS}: ${member} is not ${expected}`);
    }
  }
  return {
    sets: SETS,
    classify: classifyCommands().map((command) => ({ command, result: classifyRedisCommandSafety(command) })),
    firstToken: TOKEN_COMMANDS.map((command) => ({ command, result: firstRedisCommandToken(command) })),
    monitor: MONITOR_COMMANDS.map((command) => ({ command, result: isRedisMonitorCommand(command) })),
    batchVerdict: BATCHES.map((sql) => ({ sql, result: batchVerdictOf(sql) })),
    loopHash: sha256(loop),
  };
}

// ---------------------------------------------------------------------------- docs
const keySpec = (begin, find) => ({ begin_search: begin, find_keys: find });
const indexBegin = (index) => ({ type: "index", spec: { index } });
const keywordBegin = (keyword, startfrom) => ({ type: "keyword", spec: startfrom === undefined ? { keyword } : { keyword, startfrom } });
const rangeFind = (lastkey, keystep, limit) => ({ type: "range", spec: limit === undefined ? { lastkey, keystep } : { lastkey, keystep, limit } });
const keynumFind = (keynumidx, firstkey, keystep) => ({ type: "keynum", spec: { keynumidx, firstkey, keystep } });
// RESP2: a map is an alternating key/value array; RESP3: an array of `{ key, value }` entries.
const resp2 = (value) => (Array.isArray(value) ? value.map(resp2) : value && typeof value === "object" ? Object.entries(value).flatMap(([k, v]) => [k, resp2(v)]) : value);
const resp3 = (value) => (Array.isArray(value) ? value.map(resp3) : value && typeof value === "object" ? Object.entries(value).map(([key, v]) => ({ key, value: resp3(v) })) : value);

const GET_DOC = {
  summary: "Returns the string value of a key.",
  since: "1.0.0",
  group: "string",
  arity: 2,
  key_specs: [keySpec(indexBegin(1), rangeFind(0, 1, 0))],
  arguments: [{ name: "key", type: "key", key_spec_index: 0 }],
};
const SET_DOC = {
  summary: "Sets the string value of a key.",
  since: "1.0.0",
  group: "string",
  arity: -3,
  key_specs: [keySpec(indexBegin(1), rangeFind(0, 1, 0))],
  arguments: [
    { name: "key", type: "key" },
    { name: "value", type: "string" },
    { name: "condition", type: "oneof", flags: ["optional"], since: "2.6.12", arguments: [{ name: "nx", type: "pure-token", token: "nx" }, { name: "xx", type: "pure-token", token: "xx" }] },
    { name: "expiration", type: "oneof", flags: ["optional", "multiple_token"], arguments: [{ name: "seconds", type: "integer", token: "ex" }, { name: "keepttl", type: "pure-token", token: "KEEPTTL" }] },
  ],
};
const ZUNIONSTORE_DOC = {
  summary: "Stores the union of sorted sets.",
  group: "sorted_set",
  arity: -4,
  key_specs: [keySpec(indexBegin(1), rangeFind(0, 1, 0)), keySpec(indexBegin(2), keynumFind(0, 1, 1)), keySpec(keywordBegin("keys", 2), rangeFind(-1, 1, 0))],
  arguments: [
    { name: "destination", type: "key" },
    { name: "numkeys", type: "integer" },
    { name: "key", type: "key", flags: ["multiple"] },
    { name: "weight", type: "block", token: "weights", flags: ["optional"], arguments: [{ name: "weight", type: "integer", flags: ["multiple"] }] },
    { name: "aggregate", type: "oneof", token: "aggregate", enum: ["sum", "min", "max", ""], arguments: [{ name: "sum", type: "pure-token", token: "sum" }] },
  ],
};
const CONFIG_DOC = {
  summary: "A container for server configuration commands.",
  since: "2.0.0",
  group: "server",
  arity: -2,
  subcommands: {
    "config|get": { summary: "Returns the effective values of configuration parameters.", since: "2.0.0", group: "server", arity: -3, arguments: [{ name: "parameter", type: "string", flags: ["multiple"] }] },
    "config|set": { summary: "Sets configuration parameters in-flight.", group: "server", arity: -4, arguments: [{ name: "data", type: "block", flags: ["multiple"], arguments: [{ name: "parameter", type: "string" }, { name: "value", type: "string" }] }] },
  },
};
const UNUSABLE_DOC = {
  summary: "Odd key specs.",
  key_specs: [
    keySpec(indexBegin(1), rangeFind(0, 0, 0)),
    keySpec(indexBegin(0), rangeFind(0, 1, 0)),
    keySpec(indexBegin(-1), rangeFind(0, 1, 0)),
    keySpec({ type: "unknown", spec: { index: 1 } }, rangeFind(0, 1, 0)),
    keySpec(indexBegin(1), { type: "unknown", spec: { keystep: 1 } }),
    keySpec(indexBegin(1), { type: "range", spec: { keystep: 1 } }),
    keySpec(indexBegin(1), rangeFind(0, 1, -1)),
    keySpec(indexBegin(1), { type: "keynum", spec: { keynumidx: 0, keystep: 1 } }),
    keySpec(indexBegin(1), { type: "keynum", spec: { firstkey: 1, keystep: 1 } }),
    keySpec(keywordBegin("  ", 1), rangeFind(0, 1, 0)),
    keySpec(keywordBegin("limit"), rangeFind(0, 1)),
    keySpec(indexBegin("3"), rangeFind("-1", "2", "5")),
    keySpec(indexBegin(1), rangeFind(0, "abc", 0)),
    { begin_search: { type: "index" }, find_keys: { type: "range" } },
    {},
    "not a spec",
  ],
};

const CATALOG_GET = ["get", 2, ["readonly"], 1, 1, 1, ["@read"], [], [], []];
const CATALOG_MGET = ["mget", -2, ["readonly"], 1, -1, 1, ["@read"], [], [], []];
const CATALOG_MSET = ["mset", -3, ["write"], 1, -1, 2, [], [], [], []];
const CATALOG_SUNION = ["sinter", -2, ["readonly"], 1, 3, 1, [], [], [], []];
const CATALOG_PING = ["ping", -1, ["fast"], 0, 0, 0, [], [], [], []];
const CATALOG_CONFIG = ["config", -2, [], 0, 0, 0, [], [], [], [["config|get", -3, [], 0, 0, 0, [], [], [], []], ["config|set", -4, [], 0, 0, 0, [], [], [], []]]];

const docsInputs = () => ({
  spec: [
    { source: "completion.spec: falls back to COMMAND catalog", value: [CATALOG_GET] },
    { source: "completion.spec: merges COMMAND key positions", value: { get: { summary: "Returns a value.", arguments: [{ name: "key", type: "key" }] } } },
    { source: "completion.spec: fresh", value: { get: { summary: "fresh" } } },
    { source: "completion.spec: stale", value: { get: { summary: "stale" } } },
  ],
  hand: [
    { name: "resp3 map object", value: { get: GET_DOC, set: SET_DOC } },
    { name: "resp2 alternating", value: resp2({ get: GET_DOC, set: SET_DOC }) },
    { name: "resp3 entries", value: resp3({ get: GET_DOC, set: SET_DOC }) },
    { name: "resp2 nested union", value: resp2({ zunionstore: ZUNIONSTORE_DOC }) },
    { name: "resp3 nested union", value: resp3({ zunionstore: ZUNIONSTORE_DOC }) },
    { name: "object nested union", value: { zunionstore: ZUNIONSTORE_DOC } },
    { name: "subcommands object", value: { config: CONFIG_DOC } },
    { name: "subcommands resp2", value: resp2({ config: CONFIG_DOC }) },
    { name: "subcommands resp3", value: resp3({ config: CONFIG_DOC }) },
    { name: "unusable key specs", value: { odd: UNUSABLE_DOC } },
    { name: "unusable key specs resp2", value: resp2({ odd: UNUSABLE_DOC }) },
    { name: "names", value: { "  spaced  ": { summary: "a" }, "": { summary: "empty" }, "client|no-evict": { summary: "pipe" }, "JSON.GET": { summary: "json" }, "ft.config|get": { summary: "ft" }, "client no-touch": { summary: "t" } } },
    { name: "scalar fields", value: { x: { summary: "   ", since: "", group: " g ", arity: "-3", key_specs: "nope", arguments: "nope" }, y: { arity: "abc" }, w: { arity: "" }, v: { arity: " 7 " } } },
    { name: "argument flags", value: { x: { arguments: [{ name: "a", optional: 1, multiple: "1", multiple_token: true }, { name: "b", flags: ["Optional", " multiple-token ", "", 3, null] }, { name: "c", optional: "yes", multiple: 0, multiple_token: false }, { name: " ", type: "x" }, { type: "no-name" }, "str", null, { name: "d", enum: ["a", "", 3, "b"], token: "  ", type: "  ", summary: "  ", since: "  " }] } } },
    { name: "duplicate names", value: [["get", ["summary", "first"]], ["GET", ["summary", "second"]]] },
    { name: "entries mixed", value: [["get", { summary: "g" }], { key: "set", value: { summary: "s" } }, { key: 5, value: {} }, ["x"], 7, null, ["get2", { summary: "g2" }, "extra"]] },
    { name: "non containers", value: null },
    { name: "string", value: "OK" },
    { name: "number", value: 5 },
    { name: "empty array", value: [] },
    { name: "empty object", value: {} },
    { name: "odd flat array", value: ["get", { summary: "a" }, "set"] },
    { name: "non string keys flat", value: [1, { summary: "a" }] },
    { name: "subcommands falsy", value: { a: { summary: "a", subcommands: 0 }, b: { summary: "b", subcommands: {} }, c: { summary: "c", subcommands: [] }, d: { summary: "d", subcommands: "x" } } },
  ],
});

const catalogInputs = () => [
  { name: "get row", value: [CATALOG_GET] },
  { name: "legacy key positions", value: [CATALOG_GET, CATALOG_MGET, CATALOG_MSET, CATALOG_SUNION, CATALOG_PING] },
  { name: "subcommands in slot 10", value: [CATALOG_CONFIG, CATALOG_GET] },
  { name: "cluster node map", value: { "127.0.0.1:7000": [CATALOG_GET, CATALOG_MGET], "127.0.0.1:7001": [CATALOG_MSET] } },
  { name: "value wrapper", value: { value: [CATALOG_GET], other: [CATALOG_MSET] } },
  { name: "key step zero", value: [["a", 2, [], 1, 1, 0, [], [], [], []], ["b", 2, [], 0, 1, 1, [], [], [], []], ["c", 2, [], 1, 0, 1, [], [], [], []]] },
  { name: "numeric strings", value: [["a", "2", [], "1", "5", "2", [], [], [], []]] },
  { name: "not command infos", value: [["get", "two", [], 1, 1, 1], ["get", 2, "flags", 1, 1, 1], ["get", 2, [], "x"], [1, 2, [], 3], "get", null, 5, []] },
  { name: "short row", value: [["get", 2, [], 1]] },
  { name: "names", value: [["JSON.GET", -2, [], 1, 1, 1], [" spaced ", 2, [], 1, 1, 1], ["", 2, [], 1, 1, 1], ["client|list", 1, [], 0, 0, 0], ["Z", 1, [], 0, 0, 0], ["a", 1, [], 0, 0, 0]] },
  { name: "resp3 wrapper", value: [{ key: "x", value: [CATALOG_GET] }, { value: CATALOG_MSET }] },
  { name: "empty", value: [] },
  { name: "scalar", value: "OK" },
];

const mergeInputs = () => [
  { name: "docs win, catalog keys fill", docs: { get: { summary: "Returns a value.", arguments: [{ name: "key", type: "key" }] } }, catalog: [CATALOG_GET, CATALOG_MGET] },
  { name: "docs keep their own key specs and arity", docs: { get: GET_DOC, set: SET_DOC }, catalog: [["get", 9, [], 2, 2, 2, [], [], [], []], CATALOG_MSET, ["ping", -1, [], 0, 0, 0, [], [], [], []]] },
  { name: "subcommands and catalog-only commands", docs: { config: CONFIG_DOC }, catalog: [CATALOG_CONFIG, CATALOG_GET, CATALOG_PING] },
  { name: "docs without arity or key specs", docs: { get: { summary: "x" }, set: { arity: 3 } }, catalog: [CATALOG_GET, ["set", -3, [], 1, 1, 1, [], [], [], []]] },
  { name: "empty docs", docs: {}, catalog: [CATALOG_GET] },
  { name: "empty catalog", docs: { get: GET_DOC }, catalog: [] },
];

function docs() {
  const { spec, hand } = docsInputs();
  const parseDocs = [...spec.map((c) => ({ name: c.source, input: c.value })), ...hand.map((c) => ({ name: c.name, input: c.value }))].map((c) => ({
    ...c,
    result: plain(docsMod.parseRedisCommandDocumentation(c.input)),
  }));
  const parseCatalog = catalogInputs().map((c) => ({ name: c.name, input: c.value, result: plain(docsMod.parseRedisCommandCatalog(c.value)) }));
  const merge = mergeInputs().map((c) => ({
    name: c.name,
    docs: c.docs,
    catalog: c.catalog,
    result: plain(docsMod.mergeRedisCommandDocumentation(docsMod.parseRedisCommandDocumentation(c.docs), docsMod.parseRedisCommandCatalog(c.catalog))),
  }));
  return { parseDocs, parseCatalog, merge };
}

// ---------------------------------------------------------------------------- completion
const BINARY_DISPLAYS = [
  "plain", "", "a:b:c", "\\xac", "\\xAC", "\\XAC", "literal\\\\xAC", "literal\\xAC", "x\\\\\\xAC", "x\\\\\\\\xAC", "\\\\xAC", "\\\\\\xAC", "\\x4", "\\x4g", "\\x", "a\\xzz", "a\\x41b", "a\\\\x41b", "tab\tchar", "日本語", "日本\\x00語",
  "\\\\", "\\", "a\\", "path\\to\\x1f", "path\\\\to\\x1f", "ends\\x", "ends\\xa", "ends\\xab", "\n\\xab", "x\\xab\\xcd",
];

function completion() {
  const store = read(CS);
  const pick = (re, label) => {
    const match = store.match(re);
    if (!match) throw new Error(`${CS}: ${label} moved`);
    return match;
  };
  const cacheMax = Number(pick(/const COMPLETION_CACHE_MAX = (\d+);/, "COMPLETION_CACHE_MAX")[1]);
  const keysMax = Number(pick(/const REDIS_COMPLETION_KEYS_MAX = (\d+);/, "REDIS_COMPLETION_KEYS_MAX")[1]);
  const scanIterations = Number(pick(/redisScanKeysBatch\(connectionId, Number\(database\), 0, "\*", pageSize, (\d+), false\)/, "the completion SCAN call")[1]);
  const scanPageDefault = Number(read("lib/redis/redisKeyPattern.ts").match(/export const REDIS_SCAN_PAGE_SIZE_DEFAULT = (\d+);/)[1]);
  const regexSource = pick(/const BINARY_REDIS_KEY_ESCAPE = \/(.*)\/(\w*);/, "BINARY_REDIS_KEY_ESCAPE");
  const regex = new RegExp(regexSource[1], regexSource[2]);
  const specText = read(CS_SPEC);
  const from = specText.indexOf('it("falls back to the server COMMAND catalog');
  const to = specText.indexOf('it("preserves TDengine stable type');
  if (from < 0 || to < from) throw new Error(`${CS_SPEC}: the Redis cases moved`);
  return {
    constants: { cacheMax, keysMax, scanIterations, scanPageDefault },
    binary: BINARY_DISPLAYS.map((display) => ({ display, result: regex.test(display) })),
    specHash: sha256(specText.slice(from, to)),
    storeHashes: {
      invalidate: sha256(sfcDeclaration(store, "invalidateCompletionCache", CS)),
      keys: sha256(sfcDeclaration(store, "listRedisCompletionKeys", CS)),
      docs: sha256(sfcDeclaration(store, "listRedisCompletionCommandDocs", CS)),
      evict: sha256(sfcDeclaration(store, "evictOldestCacheEntries", CS)),
      inFlight: sha256(sfcDeclaration(store, "withCompletionInFlight", CS)),
    },
  };
}

// ---------------------------------------------------------------------------- session
const NEXT_DB_CASES = [
  [0, "SELECT 3", "OK"], [0, "select 3", "OK"], [0, "Select 15;", "OK"], [2, "SELECT 3", "ERR"], [2, "SELECT 3", null], [2, "SELECT 3", 1], [2, "SELECT 3", ["OK"]], [2, "SELECT 3", "ok"], [2, "SELECT 3", " OK"],
  [5, "  SELECT 7  ", "OK"], [5, "SELECT\t7", "OK"], [5, "SELECT 7 ;", "OK"], [5, "SELECT 7;;", "OK"], [5, "SELECT 7 8", "OK"], [5, "SELECT", "OK"], [5, "SELECT -1", "OK"], [5, "SELECT 1.5", "OK"], [5, "SELECT abc", "OK"],
  [5, "SELECT 007", "OK"], [5, "SELECT 0", "OK"], [5, "SELECT 99999999999", "OK"], [5, "PING", "OK"], [5, "GET SELECT 3", "OK"], [5, "SELECT 3 -- c", "OK"], [5, "SELECT 3", "OK"], [5, "﻿SELECT 3", "OK"],
  [5, "SELECT\n3", "OK"], [5, "XSELECT 3", "OK"], [5, "SELECT 3x", "OK"], [5, "SELECT ٣", "OK"], [5, "", "OK"], [9, "select 0", "OK"], [1, "SELECT 2", { ok: true }], [1, "SELECT 2", true],
];
const CLEAR_CASES = ["clear", "CLEAR", "Clear", "cls", "CLS", "clear;", "clear ;", " clear ", "\tcls\n", "clear;;", "clear x", "clearx", "xclear", "cl", "", "   ", ";", "cls ; ", "clear ", "﻿clear", "CLEAR\u0085", "clear ;", "cls;\n", "c lear", "SELECT clear", "clear\ncls", "ClS;", "clear; x", "clear,", "CLEARS", "cls cls"];
const KEY_TEXTS = ["cache\\session", "plain", "", "a:b:c", "日本語", "emoji 😀", "é", "tab\tkey", "nul\u0000byte", "\\", "\\\\", "a\\xac", "back\\slash\\", " space ", " ", "﻿bom", "long" + "x".repeat(300), '"quote"', "kÿz", "퟿", "￿"];
const KEY_RAWS = ["/w==", "", "Y2FjaGU=", "Y2FjaGVcc2Vzc2lvbg==", "5pel5pys6Kqe", "AA==", "!!!!", "gA==", "wA==", "4oCo", "YWJj", "7bE=", "8J+YgA==", "AAEC"];

function session() {
  const specKey = "cache\\session";
  return {
    nextDb: NEXT_DB_CASES.map(([current, command, result]) => ({ current, command, result, expected: sessionMod.nextRedisCommandDb(current, command, result) })),
    clear: CLEAR_CASES.map((command) => ({ command, result: sessionMod.isRedisClearScreenCommand(command) })),
    keyTextToRaw: KEY_TEXTS.map((text) => ({ text, result: sessionMod.redisKeyTextToRaw(text) })),
    keyRawToText: KEY_RAWS.map((raw) => ({ raw, result: sessionMod.redisKeyRawToText(raw) })),
    keyTextToDisplay: KEY_TEXTS.map((text) => ({ text, result: sessionMod.redisKeyTextToDisplay(text) })),
    specCases: { key: specKey, raw: sessionMod.redisKeyTextToRaw(specKey), roundTrip: sessionMod.redisKeyRawToText(sessionMod.redisKeyTextToRaw(specKey)), display: sessionMod.redisKeyTextToDisplay(specKey), binary: sessionMod.redisKeyRawToText("/w==") },
    specHash: sha256(read(RSE_SPEC)),
  };
}

// ---------------------------------------------------------------------------- format
const FORMAT_STRINGS = [
  "plain text", "", " ", " 5 ", "5", "-0", "1e400", "12345678901234567890", "1.234567890123456789e20", "true", "null", '"quoted"', '{"a":1}', ' {"a":1,"b":[1,2,{"c":null}]} ', '{"a":1,}', "[1,2,3]", "[]", "{}",
  '{"s":"line\\nbreak \\u00e9 \\" quote"}', '{"big":12345678901234567890,"f":1.50,"e":1E5}', '{"a":1,"a":2}', "{'a':1}", "not json {", "a\u0001b\u007fc\u0085d", "tab\there\r\nnew", "​ zero", "日本語 text", '  \n[ "x" ]\n',
  "NaN", "undefined", '"a\\u0000b"', "0123", "1 2", '{"a":1} x',
];
const FORMAT_JSON = [
  "null", "true", "false", "0", "-12", "1.5", "[]", "{}", '[1,"a",null,[true,{"k":"v"}]]', '{"a":{"b":[1,2,3]},"c":"d"}', '["OK"]',
  '[["127.0.0.1:7000","# Server\\nredis_version:7"],["127.0.0.1:7001","# Server\\nredis_version:7"]]', '[["127.0.0.1:7000","Server\\nredis_version:7"]]', '[["a","# x"],["b","y"]]', '[["a","# x"],["b"]]', '[["a","# x"],["b","# y","z"]]',
  '[["a",1]]', '[[1,"# x"]]', '[["a","# x"]]', '[["a","# "]]', '[["a","#"]]', '["a","# x"]', '["a\\u0001b","c\\u007fd"]', '{"é":"日本語"}',
];

function formatSection() {
  const head = FORMAT_STRINGS.slice(0, 20);
  return {
    string: FORMAT_STRINGS.map((text) => ({ text, result: presentationMod.formatRedisStringValue(text) })),
    commandResult: [
      ...head.map((text) => ({ text, result: presentationMod.formatRedisCommandResult(text) })),
      ...FORMAT_JSON.map((json) => ({ json, result: presentationMod.formatRedisCommandResult(JSON.parse(json)) })),
    ],
    consoleValue: [
      ...head.map((text) => ({ text, result: presentationMod.formatRedisConsoleValue(text) })),
      ...FORMAT_JSON.map((json) => ({ json, result: presentationMod.formatRedisConsoleValue(JSON.parse(json)) })),
    ],
  };
}

// ---------------------------------------------------------------------------- dashboard (P5.4 T6)
const RD = "components/redis/RedisDashboard.vue";

/** The SFC's own declarations, compiled from its text and hashed; `toLocaleString()` is pinned to en-US. */
function dashboardOracle() {
  const script = sfcScript(RD);
  const decl = (name) => sfcDeclaration(script, name, RD);
  const rawSections = { value: [] };
  const searchQuery = { value: "" };
  const computed = (fn) => ({
    get value() {
      return fn();
    },
  });
  const scope = { rawSections, searchQuery, computed };
  const names = ["parseInfoText", "findValue"];
  for (const name of names) scope[name] = evalSfcDeclaration(decl(name), name, scope, RD);
  const cards = ["totalMemory", "usedMemory", "operation", "hitRatio", "keyCount", "connectedClients", "filteredSections"];
  const texts = Object.fromEntries([...names, "fetchInfo", ...cards].map((name) => [`${RD}#${name}`, sha256(decl(name))]));
  for (const name of cards) scope[name] = evalSfcDeclaration(decl(name), name, scope, RD);
  return { scope, rawSections, searchQuery, texts };
}

const CMDSTATS_LINES = 5000;
const cmdstatsText = () => `# Commandstats\r\n${Array.from({ length: CMDSTATS_LINES }, (_, i) => `cmdstat_cmd${i}:calls=${i},usec=${i * 3},usec_per_call=3.00`).join("\r\n")}\r\n`;

const INFO_TEXTS = [
  "",
  "# Server\r\nredis_version:7.2.4\r\nuptime_in_seconds:100\r\n\r\n# Clients\r\nconnected_clients:3\r\n",
  "# Server\nredis_version:7.2.4\nos:Linux 5.15.0-91-generic x86_64\n",
  "no sections here\nkey:value\nother:thing\n",
  "key:before\n# Server\nredis_version:6.2\n",
  "# Server\nline without a colon\nredis_version:7\n",
  "#Server\nredis_version:7\n",
  "# Server\n#Clients\nconnected_clients:1\n",
  "# Memory\nused_memory_human:1.5M\nmaxmemory_policy:noeviction\nexecutable:/data/redis-server\n",
  "# Keyspace\r\ndb0:keys=1,expires=0,avg_ttl=0\r\ndb1:keys=22,expires=3,avg_ttl=100\r\n",
  "# Keyspace\n",
  "# Keyspace\r\n",
  "  # Server\nredis_version:7\n",
  "# Server \t\r\nredis_version:7\r\n",
  "# \nredis_version:7\n",
  "# Server\n:novalue\nkey:\nk:v:w:x\n",
  "# A\n# B\n# A\nx:1\n",
  "# Stats\r\nkeyspace_hits:10\r\nkeyspace_misses:5\r\n\r\n",
  "# Stats\nkeyspace_hits:10\r\r\nkeyspace_misses:5\r\r\n",
  "# Server\r\nrun_id:abc\r\r\nvalue:with\ttab\r\n",
  "# Replication\r\nrole:master\r\nconnected_slaves:0\r\nmaster_replid:0123456789abcdef\r\n",
  "# Cluster\r\ncluster_enabled:1\r\n",
  "# Modules\r\n",
  "# CPU\r\nused_cpu_sys:1.5\r\nused_cpu_user:2.5\r\n",
  "# Errorstats\r\nerrorstat_ERR:count=1\r\n",
  "# Latencystats\r\nlatency_percentiles_usec_get:p50=1.003,p99=3.007\r\n",
  "# Persistence\r\nloading:0\r\nrdb_last_save_time:1700000000\r\naof_enabled:0\r\n",
  "# Server\r\nfoo:bar\r\n# Clients\r\nconnected_clients:7\r\n# Unknown\r\nx:y\r\n",
  "# Server\n\n\nredis_version:7\n\n",
  "# Sérvér\nkéy:välue\n日本:語\n",
];
const INFO_BIG = { name: "commandstats 5000 lines", big: { lines: CMDSTATS_LINES } };

const memory = (...pairs) => `# Memory\r\n${pairs.map(([k, v]) => `${k}:${v}\r\n`).join("")}`;
const stats = (...pairs) => `# Stats\r\n${pairs.map(([k, v]) => `${k}:${v}\r\n`).join("")}`;
const clientsInfo = (value) => `# Clients\r\nconnected_clients:${value}\r\n`;
const keyspace = (...lines) => `# Keyspace\r\n${lines.join("\r\n")}\r\n`;
const CARD_TEXTS = [
  "",
  memory(["total_system_memory_human", "16.00G"], ["maxmemory_human", "2.00G"], ["used_memory_human", "1.20M"]),
  memory(["total_system_memory_human", ""], ["maxmemory_human", "2.00G"], ["used_memory_human", ""]),
  memory(["maxmemory_human", "0B"], ["used_memory_human", "900.00K"]),
  memory(["maxmemory_human", ""]),
  memory(["used_memory_human", "0B"]),
  "# Server\r\nused_memory_human:1M\r\n",
  stats(["total_commands_processed", "1234567"]),
  stats(["total_commands_processed", "999"]),
  stats(["total_commands_processed", "1000"]),
  stats(["total_commands_processed", "0"]),
  stats(["total_commands_processed", "-5"]),
  stats(["total_commands_processed", "+7"]),
  stats(["total_commands_processed", " 42"]),
  stats(["total_commands_processed", "12abc"]),
  stats(["total_commands_processed", "abc"]),
  stats(["total_commands_processed", ""]),
  stats(["total_commands_processed", "0x1F"]),
  stats(["total_commands_processed", "1e3"]),
  stats(["total_commands_processed", "1.9"]),
  stats(["total_commands_processed", "12345678901234567890"]),
  stats(["total_commands_processed", "18446744073709551616"]),
  stats(["total_commands_processed", "-0"]),
  stats(["keyspace_hits", "10"], ["keyspace_misses", "5"]),
  stats(["keyspace_hits", "1"], ["keyspace_misses", "7"]),
  stats(["keyspace_hits", "1"], ["keyspace_misses", "799"]),
  stats(["keyspace_hits", "1"], ["keyspace_misses", "199"]),
  stats(["keyspace_hits", "3"], ["keyspace_misses", "5"]),
  stats(["keyspace_hits", "2"], ["keyspace_misses", "1"]),
  stats(["keyspace_hits", "0"], ["keyspace_misses", "0"]),
  stats(["keyspace_hits", "0"], ["keyspace_misses", "9"]),
  stats(["keyspace_hits", "9"], ["keyspace_misses", "0"]),
  stats(["keyspace_hits", "x"], ["keyspace_misses", "5"]),
  stats(["keyspace_hits", "5"], ["keyspace_misses", "y"]),
  stats(["keyspace_hits", "5"]),
  stats(["keyspace_misses", "5"]),
  stats(["keyspace_hits", "999999999999"], ["keyspace_misses", "1"]),
  stats(["keyspace_hits", "-3"], ["keyspace_misses", "5"]),
  stats(["keyspace_hits", "-5"], ["keyspace_misses", "5"]),
  clientsInfo("12"),
  clientsInfo("1500"),
  clientsInfo("n/a"),
  clientsInfo(""),
  keyspace("db0:keys=1,expires=0,avg_ttl=0", "db1:keys=22,expires=3,avg_ttl=100"),
  keyspace("db0:keys=1234,expires=0", "db5:keys=8766,expires=0"),
  keyspace("db0:expires=0,keys=5", "db1:subexpires=1", "db2:xkeys=7"),
  keyspace("db0:keys=,expires=1", "db1:keys=abc"),
  keyspace(),
  "# Keyspace\r\ndb0:keys=99999999999999999999,expires=0\r\n",
  "# Server\r\nredis_version:7\r\n",
  `${memory(["used_memory_human", "5M"])}${stats(["total_commands_processed", "42"], ["keyspace_hits", "30"], ["keyspace_misses", "10"])}${clientsInfo("3")}${keyspace("db0:keys=2,expires=0")}`,
];

const FILTER_CASES = [
  ["", ""],
  ["", "x"],
  ["# Server\nredis_version:7\nredis_mode:standalone\n# Clients\nconnected_clients:1\n", ""],
  ["# Server\nredis_version:7\nredis_mode:standalone\n# Clients\nconnected_clients:1\n", "   "],
  ["# Server\nredis_version:7\nredis_mode:standalone\n# Clients\nconnected_clients:1\n", "redis"],
  ["# Server\nredis_version:7\nredis_mode:standalone\n# Clients\nconnected_clients:1\n", "REDIS"],
  ["# Server\nredis_version:7\nredis_mode:standalone\n# Clients\nconnected_clients:1\n", "  Redis_V  "],
  ["# Server\nredis_version:7\nredis_mode:standalone\n# Clients\nconnected_clients:1\n", "standalone"],
  ["# Server\nredis_version:7\nredis_mode:standalone\n# Clients\nconnected_clients:1\n", "clients"],
  ["# Server\nredis_version:7\nredis_mode:standalone\n# Clients\nconnected_clients:1\n", "connected"],
  ["# Server\nredis_version:7\nredis_mode:standalone\n# Clients\nconnected_clients:1\n", "zzz"],
  ["# Server\nredis_version:7\n# Empty\n# Clients\nconnected_clients:1\n", ""],
  ["# Server\nredis_version:7\n# Empty\n# Clients\nconnected_clients:1\n", "e"],
  ["# Server\nredis_version:7\n# Empty\n# Clients\nconnected_clients:1\n", "\t"],
  ["# Server\nredis_version:7\n# Empty\n# Clients\nconnected_clients:1\n", "﻿redis"],
  ["# Memory\nUsed_Memory:1\nused_memory_human:1M\n", "USED_MEMORY"],
  ["# Memory\nUsed_Memory:1\nused_memory_human:1M\n", "_human"],
  ["# Keyspace\ndb0:keys=1\ndb1:keys=2\n", "db"],
  ["# Keyspace\ndb0:keys=1\ndb1:keys=2\n", "keys"],
  ["# Sérvér\nkéy:1\nKÉY2:2\n", "ké"],
];

const SELECT_PAIRS = [["10.0.0.1:7000", "# Server\nrole:a\n"], ["10.0.0.2:7001", "# Server\nrole:b\n"], ["10.0.0.3", "# Server\nrole:c\n"]];
const SELECT_CASES = [
  { name: "cluster pairs, no list yet", value: SELECT_PAIRS, cluster: true, haveNodes: false, selected: null },
  { name: "cluster pairs, restored address", value: SELECT_PAIRS, cluster: true, haveNodes: false, selected: "10.0.0.2:7001" },
  { name: "cluster pairs, selected address", value: SELECT_PAIRS, cluster: true, haveNodes: true, selected: "10.0.0.2:7001" },
  { name: "cluster pairs, unknown address falls back to the first", value: SELECT_PAIRS, cluster: true, haveNodes: true, selected: "9.9.9.9:1" },
  { name: "cluster pairs, a pair without a port never matches", value: SELECT_PAIRS, cluster: true, haveNodes: true, selected: "10.0.0.3:6379" },
  { name: "cluster, empty array", value: [], cluster: true, haveNodes: false, selected: null },
  { name: "cluster, non-array object", value: { a: 1 }, cluster: true, haveNodes: false, selected: null },
  { name: "cluster, string value", value: "# Server\nrole:s\n", cluster: true, haveNodes: false, selected: null },
  { name: "standalone, string value", value: "# Server\nrole:s\n", cluster: false, haveNodes: false, selected: null },
  { name: "standalone, array value is ignored", value: SELECT_PAIRS, cluster: false, haveNodes: false, selected: null },
  { name: "cluster, short and odd items", value: [["only-one"], "text", [1, 2], null, ["host:0", "# Server\nrole:z\n"], ["h:77x", "x"], ["", "e"], ["a:b:c", "x"]], cluster: true, haveNodes: false, selected: null },
  { name: "cluster, non-string pair parts", value: [[7000, 12], [null, true], [["a", "b"], { x: 1 }]], cluster: true, haveNodes: false, selected: null },
];

const RESTORE_INTERVALS = [-1, 0, 1, 2, 5, 10, 15, 30, 60, 120, 5.5];

function dashboard() {
  const original = Number.prototype.toLocaleString;
  Number.prototype.toLocaleString = function (locales, options) {
    return original.call(this, locales ?? "en-US", options);
  };
  try {
    const { scope, rawSections, searchQuery, texts } = dashboardOracle();
    const parse = (text) => scope.parseInfoText(text);
    const sectionsOf = (text) => plain(parse(text));
    const summary = (sections) => sections.map((s) => ({ name: s.name, count: s.entries.length, first: s.entries[0] ?? null, last: s.entries[s.entries.length - 1] ?? null }));
    const cardsOf = (text) => {
      rawSections.value = parse(text);
      return { totalMemory: scope.totalMemory.value, usedMemory: scope.usedMemory.value, operations: scope.operation.value, hitRatio: scope.hitRatio.value, keyCount: scope.keyCount.value, clients: scope.connectedClients.value };
    };
    const filterOf = (text, query) => {
      rawSections.value = parse(text);
      searchQuery.value = query;
      return plain(scope.filteredSections.value);
    };
    // fetchInfo `RD:138-166`, re-stated over plain arguments (the declaration is hashed in `sourceHashes`).
    const selectInfoText = ({ value, cluster, haveNodes, selected }) => {
      let text = "";
      let nodes = null;
      if (cluster && Array.isArray(value)) {
        const pairs = value.map((item) => (Array.isArray(item) && item.length >= 2 ? [String(item[0]), String(item[1])] : ["", ""]));
        if (!haveNodes) {
          nodes = pairs.map(([addr]) => {
            const [host, portStr] = addr.split(":");
            return { host, port: parseInt(portStr, 10) || 6379 };
          });
        }
        const found = pairs.find(([addr]) => addr === selected);
        if (found) text = found[1];
        else if (pairs.length > 0) text = pairs[0][1];
      } else if (typeof value === "string") {
        text = value;
      }
      return { text, nodes };
    };
    return {
      cmdstatsLines: CMDSTATS_LINES,
      info: [
        ...INFO_TEXTS.map((text, i) => ({ name: `info ${i}`, text, result: sectionsOf(text) })),
        { ...INFO_BIG, result: summary(parse(cmdstatsText())) },
      ],
      cards: CARD_TEXTS.map((text, i) => ({ name: `cards ${i}`, text, result: cardsOf(text) })),
      filter: FILTER_CASES.map(([text, query], i) => ({ name: `filter ${i}`, text, query, result: filterOf(text, query) })),
      select: SELECT_CASES.map((c) => ({ ...c, result: selectInfoText(c) })),
      restore: RESTORE_INTERVALS.map((value) => ({ value, result: [0, 5, 10, 30, 60].includes(value) ? value : 0 })),
      autoRefreshOptions: [0, 1, 5, 15, 30],
      sourceHashes: texts,
    };
  } finally {
    Number.prototype.toLocaleString = original;
  }
}

// ---------------------------------------------------------------------------- queryResult (P5.4 T4)
const RQR = "lib/redis/redisQueryResult.ts";
const RQR_SPEC = "lib/redis/redisQueryResult.spec.ts";
const queryResultMod = await importVue(RQR);

// [valueJson, elapsedMs, command]. The first seven are the cases of redisQueryResult.spec.ts (re-stated, the
// spec text hashed in `specHash`), the rest are hand cases. `command` null = the argument is omitted.
const QUERY_RESULT_CASES = [
  ['["carol","300","bob","200","alice","100"]', 5, "ZREVRANGE issue7229_repro:zset 0 -1 WITHSCORES"],
  ['["alice","1.5"]', 5, "zrange myset 0 -1 withscores"],
  ['["alice","bob"]', 5, "ZRANGE myset 0 -1"],
  ['["name","alice","age","30"]', 5, "HGETALL myhash"],
  ['["a","b","c"]', 5, "LRANGE my:WITHSCORES:list 0 -1"],
  ['["x","y"]', 5, "SMEMBERS WITHSCORES"],
  ['["alice","1","bob","2"]', 5, "ZRANGEBYSCORE myzset -inf +inf WITHSCORES"],
  ['["a","1","b"]', 2, "HGETALL h"],
  ['["a"]', 2, "HGETALL h"],
  ["[]", 2, "HGETALL h"],
  ['[{"key":"f","value":"v"},{"key":"g","value":"w"}]', 2, "HGETALL h"],
  ['[{"key":"f","value":"v"}]', 2, "HGETALL h"],
  ['["f",1,"g",null,"h",{"x":[1]}]', 2, "hgetall h"],
  ['["f","v"]', 2, "  HGETALL\th  "],
  ['["f","v"]', 2, "HGETALLX h"],
  ['["f","v"]', 2, null],
  ['["f","v"]', 2, ""],
  ['["m","1"]', 1, "ZRANGE z 0 -1 WITHSCORES"],
  ['["m","1"]', 1, "ZREVRANGE z 0 -1 WithScores"],
  ['["m","1"]', 1, "ZRANGEBYSCORE z 0 1 WITHSCORES LIMIT 0 1"],
  ['["m","1"]', 1, "ZREVRANGEBYSCORE z 1 0 WITHSCORES"],
  ['["m","1"]', 1, "ZRANDMEMBER z 5 WITHSCORES"],
  ['["m","1"]', 1, "ZDIFF 2 a b WITHSCORES"],
  ['["m","1"]', 1, "ZINTER 2 a b WITHSCORES"],
  ['["m","1"]', 1, "ZUNION 2 a b WITHSCORES"],
  ['["m","1","n"]', 1, "ZRANGE z 0 -1 WITHSCORES"],
  ['["m","1"]', 1, "ZRANGE WITHSCORES_key 0 -1"],
  ['["m","1"]', 1, "ZRANGE z 0 -1 NOWITHSCORES"],
  ['["m","1"]', 1, "ZRANGE z 0 -1 withscores2"],
  ['["m","1"]', 1, "ZRANGE z 0 -1 :WITHSCORES:"],
  ['["m","1"]', 1, "ZSCORE z WITHSCORES"],
  ['[1,2]', 1, "ZRANGE z 0 -1 WITHSCORES"],
  ['["a","b"]', 1, "SMEMBERS WITHSCORES"],
  ['[["127.0.0.1:7000","# Server\\nredis_version:7"],["127.0.0.1:7001","# Server\\nredis_version:7"]]', 3, "INFO"],
  ['[["a","b"]]', 3, "INFO"],
  ['[["a",1]]', 3, "XYZ"],
  ['[["a","b"],["c"]]', 3, "XYZ"],
  ['[["a","b","c"]]', 3, "XYZ"],
  ['[["a","b"],["c","d"]]', 3, null],
  ['[[],[]]', 3, "XYZ"],
  ['[["a","b"],"c"]', 3, "XYZ"],
  ['[["a","b"],["c",null]]', 3, "XYZ"],
  ['[[1,2],[3,4]]', 3, "XYZ"],
  ['[["a",["b"]]]', 3, "XYZ"],
  ['[1,"two",true,null,[3,"four"],{"k":"v"}]', 3, "LRANGE l 0 -1"],
  ['[[1,[2,[3]]]]', 3, "XYZ"],
  ['[]', 3, "LRANGE l 0 -1"],
  ['[null]', 3, "LRANGE l 0 -1"],
  ['["{\\"a\\":1}","plain"]', 3, "LRANGE l 0 -1"],
  ["null", 1, "GET k"],
  ["42", 1, "INCR k"],
  ["1.5", 1, "INCRBYFLOAT k 0.5"],
  ["true", 1, "XYZ"],
  ['"OK"', 1, "SET k v"],
  ['"hello"', 1, "GET k"],
  ['"{\\"a\\":1,\\"b\\":[1,2]}"', 1, "GET k"],
  ['"line1\\nline2"', 1, "GET k"],
  ['"# Server\\r\\nredis_version:7"', 1, "INFO"],
  ['{"a":1}', 1, "XYZ"],
  ['{"key":"f","value":"v"}', 1, "XYZ"],
  ['"WITHSCORES"', 1, "ZRANGE z 0 -1 WITHSCORES"],
  ["null", 1, "HGETALL h"],
  ['"a"', 1, "HGETALL h"],
  ['["a","1"]', 0.4, "ZRANGE z 0 -1 WITHSCORES"],
  ['["a","1"]', 0.5, "ZRANGE z 0 -1 WITHSCORES"],
  ['["a","1"]', 2.5, "ZRANGE z 0 -1 WITHSCORES"],
  ['["a","1"]', 1.4999, "ZRANGE z 0 -1 WITHSCORES"],
  ['["a","1"]', -1, "ZRANGE z 0 -1 WITHSCORES"],
  ['["a","1"]', -0.4, "ZRANGE z 0 -1 WITHSCORES"],
  ['"x"', 1234.5, "GET k"],
  ['"x"', 0, "GET k"],
];

function queryResultSection() {
  const shape = (r) => ({ columns: r.columns, rows: plain(r.rows), affected_rows: r.affected_rows, execution_time_ms: r.execution_time_ms });
  return {
    cases: QUERY_RESULT_CASES.map(([valueJson, elapsed, command]) => ({
      valueJson,
      elapsed,
      command,
      result: shape(command === null ? queryResultMod.redisCommandResultToQueryResult(JSON.parse(valueJson), elapsed) : queryResultMod.redisCommandResultToQueryResult(JSON.parse(valueJson), elapsed, command)),
    })),
    specHash: sha256(read(RQR_SPEC)),
  };
}

// ---------------------------------------------------------------------------- monitor (P5.4 T5)
const monitorMod = await importVue(RMO);

const MONITOR_RUN_INPUTS = ["MONITOR", "monitor", " MONITOR ", "MONITOR;", " MONITOR; ", "Monitor ;", "MONITOR\t;", "MONITOR\u00a0;", "", "   ", "MONITOR extra", "MONITOR;;", "MONITOR; FLUSHALL", "MONITORS", "MONITO", "XMONITOR", "MONITOR\n", "\ufeffMONITOR", "; MONITOR", "MONITOR ; extra"];
// [prefix, count, suffix]
const MONITOR_TRUNCATIONS = [
  ["abc", 1, ""],
  ["a", 16383, ""],
  ["a", 16384, ""],
  ["a", 16385, ""],
  ["a", 20000, ""],
  ["a", 16383, "\u{1F600}"],
  ["a", 16382, "\u{1F600}"],
  ["a", 16384, "\u{1F600}"],
  ["\u00e9", 16385, ""],
  ["\u{1F600}", 8193, ""],
];

function monitorSection() {
  return {
    maxRows: monitorMod.REDIS_MONITOR_MAX_ROWS,
    commands: MONITOR_RUN_INPUTS.map((command) => ({ command, result: monitorMod.isRedisMonitorCommand(command) })),
    truncations: MONITOR_TRUNCATIONS.map(([prefix, count, suffix]) => {
      const cut = (prefix.repeat(count) + suffix).slice(0, 16384);
      const last = cut.charCodeAt(cut.length - 1);
      return { prefix, count, suffix, vueUnits: cut.length, vueLoneSurrogate: last >= 0xd800 && last <= 0xdbff };
    }),
  };
}

// ---------------------------------------------------------------------------- output
export function buildFixture() {
  // P5.4 Task 3 (redis-console-completion-cases.mjs): `tokenizer`, `diagnostics` and the case lists of `completion`.
  const task3 = completionSections();
  return {
    generatedBy: SCRIPT,
    sourceHashes: { ...Object.fromEntries([RCT, RCS, RMO, RCD, RSE, RVP, RQR].map((path) => [path, sha256(read(path))])), ...task3.sourceHashes },
    commandTable: commandTable(),
    safety: safety(),
    docs: docs(),
    completion: { ...completion(), ...task3.completionCases },
    tokenizer: task3.tokenizer,
    diagnostics: task3.diagnostics,
    session: session(),
    format: formatSection(),
    queryResult: queryResultSection(),
    monitor: monitorSection(),
    dashboard: dashboard(),
  };
}

const rs = (value) => `"${String(value).replace(/[\\"]/g, (c) => `\\${c}`)}"`;
const rsList = (values) => `&[${values.map(rs).join(", ")}]`;

export function renderTables() {
  const lines = ["// @generated by scripts/gpui/redis-console-parity.mjs. Do not edit.", "// Data only; redis/safety.rs and redis/command_table.rs wrap it in typed accessors.", ""];
  lines.push("/// `REDIS_COMMAND_TABLE` (lib/redis/redisCommandTable.ts) after `commandTableSafety`, sorted by name:");
  lines.push("/// (UPPER name, arity, group, safety `allowed|write|confirm|blocked`).");
  lines.push("pub const COMMAND_TABLE: &[(&str, i32, &str, &str)] = &[");
  for (const [name, arity, group, safetyName] of ENTRIES) lines.push(`    (${rs(name)}, ${arity}, ${rs(group)}, ${rs(safetyName)}),`);
  lines.push("];", "");
  const sets = [["BLOCKED_COMMANDS", "BLOCKED_COMMANDS"], ["CONFIRM_COMMANDS", "CONFIRM_COMMANDS"], ["WRITE_COMMANDS", "WRITE_COMMANDS"], ["ALLOWED_COMMANDS", "ALLOWED_COMMANDS"]];
  for (const [rustName, key] of sets) {
    lines.push(`/// \`${key}\` of lib/redis/redisCommandSafety.ts, in source order (${SETS[key].length} entries).`);
    lines.push(`pub const ${rustName}: &[&str] = &[`);
    for (const member of SETS[key]) lines.push(`    ${rs(member)},`);
    lines.push("];", "");
  }
  lines.push("/// `NON_MUTATING_BLOCKED` of lib/redis/redisCommandTable.ts.");
  lines.push(`pub const NON_MUTATING_BLOCKED: &[&str] = ${rsList(NON_MUTATING_BLOCKED)};`);
  return `${lines.join("\n")}\n`;
}

const isMain = process.argv[1] && process.argv[1].endsWith("redis-console-parity.mjs");
if (isMain) {
  const json = compactJson(buildFixture());
  const tables = renderTables();
  if (process.argv.includes("--check")) {
    const stale = [];
    if (readCurrent(OUTPUT) !== json) stale.push("redis-console-parity.json");
    if (!existsSync(TABLES) || readFileSync(TABLES, "utf8") !== tables) stale.push("console_tables_generated.rs");
    if (stale.length) {
      console.error(`${stale.join(" and ")} is stale or missing.`);
      console.error(`Regenerate: TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx ${SCRIPT}`);
      process.exit(1);
    }
    console.log("redis-console-parity.json and console_tables_generated.rs are up to date");
  } else {
    writeFileSync(OUTPUT, json);
    writeFileSync(TABLES, tables);
    console.log(`wrote ${OUTPUT}\nwrote ${TABLES}`);
  }
  process.exit(0);
}
