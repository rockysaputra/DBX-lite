// P5.4 Task 3: replayable cases for the Redis completion engine, the tokenizer and the syntax diagnostics. Imported by
// scripts/gpui/redis-console-parity.mjs, which writes them into crates/dbx-gpui/tests/fixtures/redis-console-parity.json:
//
// - top-level `tokenizer`: lib/redis/redisCommandTokenizer.ts `tokenizeRedisLine` over 60+ lines.
// - `completion.docSets` (raw server `COMMAND DOCS` values, parsed by the Vue parser and by the Rust one),
//   `completion.cases` (80+ texts with a cursor over `getRedisCompletionContext` and `buildRedisCompletionItems`, items
//   recorded in full), `completion.takesKey` (`takesKeyArgument` over range, keynum and keyword key specs),
//   `completion.autoOpen` (`shouldAutoOpenRedisCompletion`), `completion.validFor`.
// - top-level `diagnostics`: lib/redis/redisSyntaxDiagnostics.ts `buildRedisSyntaxDiagnostics` over 60+ sources (with
//   the offset range lib/sql/semantic/diagnostics.ts `sqlTextSpanToOffsetRange` gives each mark) and
//   `shouldRunRedisDiagnostics` over 20+ cases.
//
// Cursors are written as `|` inside the text (removed); a text without one has the cursor at its end. Columns and
// offsets are UTF-16 units; every text here is BMP, where they equal the Rust port's characters (R10).
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { SRC, evalSfcDeclaration, importVue, sfcDeclaration, sha256 } from "./parity-harness.mjs";
import { plain } from "./spec-harvest.mjs";

const RTK = "lib/redis/redisCommandTokenizer.ts";
const RCP = "lib/redis/redisCompletion.ts";
const RSD = "lib/redis/redisSyntaxDiagnostics.ts";
const RCD = "lib/redis/redisCommandDocs.ts";
const SQD = "lib/sql/semantic/diagnostics.ts";
const read = (path) => readFileSync(join(SRC, path), "utf8");

export const COMPLETION_SOURCES = [RTK, RCP, RSD, SQD];

const tokenizerMod = await importVue(RTK);
const completionMod = await importVue(RCP);
const diagnosticsMod = await importVue(RSD);
const docsMod = await importVue(RCD);

// `sqlTextSpanToOffsetRange` is private to diagnostics.ts: compiled from its source text.
const sqdText = read(SQD);
// The return type of the first holds braces, which the declaration scanner would take for its body: both are cut by hand.
const spanStart = sqdText.indexOf("function sqlTextSpanToOffsetRange(");
const positionStart = sqdText.indexOf("function sqlTextPositionToOffset(");
const positionEnd = sqdText.indexOf("\nfunction ", positionStart + 10);
if (spanStart < 0 || positionStart < spanStart || positionEnd < 0) throw new Error(`${SQD}: the span helpers moved`);
const spanSource = sqdText.slice(spanStart, positionEnd);
const sqlTextSpanToOffsetRange = evalSfcDeclaration(spanSource, "sqlTextSpanToOffsetRange", {}, SQD);

// ---------------------------------------------------------------------------- tokenizer
const TOKENIZER_LINES = [
  "", " ", "\t", "GET", "GET k", "  GET   k  ", "GET k;", "GET k ;", "GET k;;", "GET k ; ;", ";", " ; ", "GET\tk", "GET\t\tk\t", "SET k v", 'SET k "a b"', "SET k 'a b'", 'SET "k k" v', "SET 'k k' v",
  'SET k "a b', "SET k 'a b", 'SET k "', "SET k '", '"', "'", 'SET k ""', "SET k ''", 'SET "" v', 'SET k "a" "b"', 'SET k "a"b', 'SET k a"b c"d', "SET k \"it's\"", "SET k 'say \"hi\"'", 'SET k "a\\"b"',
  "SET k 'a\\'b'", "SET k a\\ b", 'SET k "a\\nb"', 'SET k "a\\rb\\tc"', "SET k a\\", "SET k \\", "\\", "SET k \"a\\", 'SET k "a\\\\b"', "SET k \\x41", "SET k \\n", "SET k a\\;", "GET k\\;",
  'SET k "x;"', 'SET k "x" ;', 'SET k "unterminated;', "  ", " GET k", "GET　k", "﻿GET k", "GET k ", "SET é ü", "SET 日本語 値", 'SET "日本 語" v', "SET k \"日本", "CLIENT   LIST  TYPE normal",
  'EVAL "return redis.call(\'get\', KEYS[1])" 1 k', "SET k v # comment", "-- note", 'ECHO "a  b   c"', "ECHO a\\ \\ b", 'SET k "a" ; extra', "GET k\r", "GET k\r\n", "GET\rk",
];

function tokenizer() {
  return TOKENIZER_LINES.map((text) => ({ text, result: plain(tokenizerMod.tokenizeRedisLine(text)) }));
}

// ---------------------------------------------------------------------------- docs (raw server shape)
const keySpec = (begin, find) => ({ begin_search: begin, find_keys: find });
const indexBegin = (index) => ({ type: "index", spec: { index } });
const keywordBegin = (keyword, startfrom) => ({ type: "keyword", spec: startfrom === undefined ? { keyword } : { keyword, startfrom } });
const rangeFind = (lastkey, keystep, limit) => ({ type: "range", spec: { lastkey, keystep, limit } });
const keynumFind = (keynumidx, firstkey, keystep) => ({ type: "keynum", spec: { keynumidx, firstkey, keystep } });
const KEY1 = [keySpec(indexBegin(1), rangeFind(0, 1, 0))];
const pure = (name, token) => ({ name, type: "pure-token", token });

// expiry.spec.ts:456-463 `completionCommands`, in the server's shape.
const MODULE_DOCS = {
  get: { group: "string", arity: 2, key_specs: KEY1 },
  getex: { group: "string", arity: -2, key_specs: KEY1 },
  getset: { group: "string", arity: 3, key_specs: KEY1 },
  ping: { group: "connection", arity: -1, key_specs: [] },
  set: { group: "string", arity: -3, key_specs: KEY1 },
  vget: { group: "string", arity: 2, summary: "Reads a vendor key.", key_specs: KEY1 },
};
// expiry.spec.ts:1095-1107: the XREAD document of the "documented argument keyword" case.
const XREAD_SPEC_DOC = {
  group: "stream",
  arity: -4,
  key_specs: [],
  arguments: [
    { name: "count", token: "COUNT", type: "integer", flags: ["optional"] },
    { name: "streams", token: "STREAMS", type: "block", arguments: [{ name: "key", type: "key", flags: ["multiple"] }] },
  ],
};
// expiry.spec.ts:1136-1147: the GETBIT document of the "documented examples" case.
const GETBIT_DOC = {
  group: "bitmap",
  arity: 3,
  key_specs: KEY1,
  arguments: [
    { name: "key", type: "key" },
    { name: "offset", type: "integer" },
  ],
};

const SET_FULL = {
  summary: "Sets the string value of a key.",
  since: "1.0.0",
  group: "string",
  arity: -3,
  key_specs: KEY1,
  arguments: [
    { name: "key", type: "key" },
    { name: "value", type: "string" },
    { name: "condition", type: "oneof", flags: ["optional"], since: "2.6.12", arguments: [pure("nx", "NX"), pure("xx", "XX")] },
    { name: "get", type: "pure-token", token: "GET", flags: ["optional"], since: "6.2.0" },
    { name: "expiration", type: "oneof", flags: ["optional"], arguments: [{ name: "seconds", type: "integer", token: "EX" }, { name: "milliseconds", type: "integer", token: "PX" }, pure("keepttl", "KEEPTTL")] },
  ],
};
const DEL_DOC = { group: "generic", arity: -2, summary: "Deletes one or more keys.", key_specs: [keySpec(indexBegin(1), rangeFind(-1, 1, 0))], arguments: [{ name: "key", type: "key", flags: ["multiple"] }] };
const MSET_DOC = {
  group: "string",
  arity: -3,
  key_specs: [keySpec(indexBegin(1), rangeFind(-1, 2, 0))],
  arguments: [{ name: "data", type: "block", flags: ["multiple"], arguments: [{ name: "key", type: "key" }, { name: "value", type: "string" }] }],
};
const BLPOP_DOC = {
  group: "list",
  arity: -3,
  summary: "Removes and returns the first element in a list, or blocks until one is available.",
  key_specs: [keySpec(indexBegin(1), rangeFind(-2, 1, 0))],
  arguments: [{ name: "key", type: "key", flags: ["multiple"] }, { name: "timeout", type: "double" }],
};
const LMPOP_DOC = {
  group: "list",
  arity: -4,
  key_specs: [keySpec(indexBegin(1), keynumFind(0, 1, 1))],
  arguments: [
    { name: "numkeys", type: "integer" },
    { name: "key", type: "key", flags: ["multiple"] },
    { name: "where", type: "oneof", arguments: [pure("left", "LEFT"), pure("right", "RIGHT")] },
    { name: "count", type: "integer", token: "COUNT", flags: ["optional"] },
  ],
};
const ZUNIONSTORE_DOC = {
  group: "sorted_set",
  arity: -4,
  key_specs: [keySpec(indexBegin(1), rangeFind(0, 1, 0)), keySpec(indexBegin(2), keynumFind(0, 1, 1))],
  arguments: [
    { name: "destination", type: "key" },
    { name: "numkeys", type: "integer" },
    { name: "key", type: "key", flags: ["multiple"] },
    { name: "weight", type: "integer", token: "WEIGHTS", flags: ["optional", "multiple"] },
    { name: "aggregate", type: "oneof", token: "AGGREGATE", flags: ["optional"], arguments: [pure("sum", "SUM"), pure("min", "MIN"), pure("max", "MAX")] },
  ],
};
const XREAD_DOC = {
  group: "stream",
  arity: -4,
  key_specs: [keySpec(keywordBegin("STREAMS", 1), rangeFind(-1, 1, 2))],
  arguments: [
    { name: "count", type: "integer", token: "COUNT", flags: ["optional"] },
    { name: "milliseconds", type: "integer", token: "BLOCK", flags: ["optional"] },
    { name: "streams", type: "block", token: "STREAMS", arguments: [{ name: "key", type: "key", flags: ["multiple"] }, { name: "id", type: "string", flags: ["multiple"] }] },
  ],
};
const MIGRATE_DOC = {
  group: "generic",
  arity: -6,
  key_specs: [keySpec(indexBegin(3), rangeFind(0, 1, 0)), keySpec(keywordBegin("KEYS", -2), rangeFind(-1, 1, 0))],
  arguments: [
    { name: "host", type: "string" },
    { name: "port", type: "integer" },
    { name: "key-selector", type: "oneof", arguments: [{ name: "key", type: "key" }, { name: "empty-string", type: "pure-token", token: '""' }] },
    { name: "destination-db", type: "integer" },
    { name: "timeout", type: "integer" },
    { name: "copy", type: "pure-token", token: "COPY", flags: ["optional"] },
    { name: "replace", type: "pure-token", token: "REPLACE", flags: ["optional"] },
    { name: "keys", type: "key", token: "KEYS", flags: ["optional", "multiple"] },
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
    "config|resetstat": { summary: "Resets the server statistics.", group: "server", arity: 2 },
  },
};
const CLIENT_DOC = {
  group: "connection",
  arity: -2,
  subcommands: {
    "client|list": {
      summary: "Lists open connections.",
      group: "connection",
      arity: -2,
      arguments: [
        { name: "client-type", type: "oneof", token: "TYPE", flags: ["optional"], arguments: [pure("normal", "NORMAL"), pure("master", "MASTER"), pure("replica", "REPLICA"), pure("pubsub", "PUBSUB")] },
        { name: "client-id", type: "integer", token: "ID", flags: ["optional", "multiple"] },
      ],
    },
    "client|setname": { summary: "Sets the connection name.", group: "connection", arity: 3, arguments: [{ name: "connection-name", type: "string" }] },
    "client|kill": {
      group: "connection",
      arity: -3,
      arguments: [
        {
          name: "filter",
          type: "oneof",
          arguments: [
            { name: "old-format", type: "string" },
            { name: "new-format", type: "oneof", flags: ["multiple"], arguments: [{ name: "client-id", type: "integer", token: "ID", flags: ["optional"] }, { name: "skipme", type: "oneof", token: "SKIPME", flags: ["optional"], arguments: [pure("yes", "YES"), pure("no", "NO")] }] },
          ],
        },
      ],
    },
  },
};
const OBJECT_DOC = {
  group: "generic",
  arity: -2,
  subcommands: {
    "object|encoding": { summary: "Returns the internal encoding of a Redis object.", group: "generic", arity: 3, key_specs: [keySpec(indexBegin(2), rangeFind(0, 1, 0))], arguments: [{ name: "key", type: "key" }] },
    "object|freq": { group: "generic", arity: 3, key_specs: [keySpec(indexBegin(2), rangeFind(0, 1, 0))], arguments: [{ name: "key", type: "key" }] },
  },
};
const XGROUP_DOC = {
  group: "stream",
  arity: -2,
  subcommands: {
    "xgroup|create": {
      group: "stream",
      arity: -5,
      key_specs: [keySpec(indexBegin(2), rangeFind(0, 1, 0))],
      arguments: [
        { name: "key", type: "key" },
        { name: "group", type: "string" },
        { name: "id-selector", type: "oneof", arguments: [{ name: "id", type: "string" }, pure("new-id", "$")] },
        { name: "mkstream", type: "pure-token", token: "MKSTREAM", flags: ["optional"] },
        { name: "entries-read", type: "integer", token: "ENTRIESREAD", flags: ["optional"] },
      ],
    },
  },
};
const JSON_GET_DOC = {
  group: "json",
  arity: -2,
  key_specs: KEY1,
  arguments: [
    { name: "key", type: "key" },
    { name: "indent", type: "string", token: "INDENT", flags: ["optional"] },
    { name: "path", type: "string", flags: ["optional", "multiple"] },
  ],
};
const SCAN_DOC = {
  group: "generic",
  arity: -2,
  arguments: [
    { name: "cursor", type: "integer" },
    { name: "pattern", type: "pattern", token: "MATCH", flags: ["optional"] },
    { name: "count", type: "integer", token: "COUNT", flags: ["optional"] },
    { name: "type", type: "string", token: "TYPE", flags: ["optional"] },
  ],
};
const ZADD_DOC = {
  group: "sorted_set",
  arity: -4,
  key_specs: KEY1,
  arguments: [
    { name: "key", type: "key" },
    { name: "condition", type: "oneof", flags: ["optional"], enum: ["nx", "xx"] },
    { name: "change", type: "pure-token", token: "CH", flags: ["optional"] },
    { name: "data", type: "block", flags: ["multiple"], arguments: [{ name: "score", type: "double" }, { name: "member", type: "string" }] },
  ],
};
const ODD_DOC = {
  group: "weird",
  arity: -2,
  summary: "Odd argument shapes.",
  key_specs: KEY1,
  arguments: [
    { name: "bad name!", type: "string" },
    { name: "mode", type: "string", token: "MODE", flags: ["optional"], enum: ["fast", "slow", ""] },
    { name: "  ", type: "string", flags: ["optional"] },
  ],
};

const RICH_DOCS = {
  ...MODULE_DOCS,
  set: SET_FULL,
  del: DEL_DOC,
  mset: MSET_DOC,
  blpop: BLPOP_DOC,
  lmpop: LMPOP_DOC,
  zunionstore: ZUNIONSTORE_DOC,
  xread: XREAD_DOC,
  migrate: MIGRATE_DOC,
  config: CONFIG_DOC,
  client: CLIENT_DOC,
  object: OBJECT_DOC,
  xgroup: XGROUP_DOC,
  "json.get": JSON_GET_DOC,
  scan: SCAN_DOC,
  zadd: ZADD_DOC,
  odd: ODD_DOC,
  "memory usage": { group: "server", arity: -3, key_specs: [keySpec(indexBegin(2), rangeFind(0, 1, 0))], arguments: [{ name: "key", type: "key" }, { name: "count", type: "integer", token: "SAMPLES", flags: ["optional"] }] },
};

const DOC_SETS = {
  module: MODULE_DOCS,
  stream: { ...MODULE_DOCS, xread: XREAD_SPEC_DOC },
  getbit: { getbit: GETBIT_DOC },
  rich: RICH_DOCS,
  empty: {},
};

const KEYS = ["user:1", "user:2", "user name", "order:99", "cache;", "plain", 'q"uote', "a\tb", "", "é:ü", "日本語"];

// `[docSet, text-with-cursor]`.
const CASES = [
  ["module", "VGE"], ["module", "VGET "], ["module", 'VGET "user'], ["module", "GE"], ["module", "g"], ["module", ""], ["module", " "], ["module", "PING "], ["module", "get "], ["module", "Get"], ["module", "SET k "],
  ["module", "SET k v "], ["module", "set"], ["module", "VGET user:1 "], ["module", "VGET us"], ["module", "VGET :1"], ["module", "VGET ZZ"], ["module", "VGET 'user"], ["module", "NOPE "], ["module", "G"],
  ["module", "PING\nVGE"], ["module", "GET a\n\nSET k "], ["module", "GET a\r\nVGET "], ["module", "VG|ET x"], ["module", "SET| k v"], ["module", "|"], ["module", "|VGET"], ["module", "GET k|;"], ["module", "GET k;"],
  ["stream", "XREAD C"], ["stream", "XREAD COUNT 5 "], ["stream", "XREAD COUNT "], ["stream", "XREAD COUNT 5 S"], ["stream", "XREAD COUNT 5 STREAMS "], ["stream", "XREAD "], ["stream", "xread c"], ["stream", "XREAD STREAMS a"],
  ["getbit", "GETB"], ["getbit", "GETBIT "], ["getbit", "GETBIT key "], ["getbit", "GETBIT key 0 "], ["getbit", "getbit"],
  ["rich", "CLIENT "], ["rich", "CLIENT L"], ["rich", "CLIENT LIST "], ["rich", "CLIENT LIST TYPE "], ["rich", "CLIENT LIST TYPE N"], ["rich", "CLIENT LIST TYPE normal "], ["rich", "CLIENT LIST ID 5 "], ["rich", "CLIENT KILL "],
  ["rich", "CLIENT KILL ID 5 "], ["rich", "CLIENT KILL ID 5 SKIPME "], ["rich", "client set"], ["rich", "CLIENT SETNAME "],
  ["rich", "CONFIG "], ["rich", "CONFIG SET "], ["rich", "CONFIG G"], ["rich", "config get "], ["rich", "CONFIG RESETSTAT "], ["rich", "OBJECT "], ["rich", "OBJECT ENCODING "], ["rich", "OBJECT ENCODING user"],
  ["rich", "XGROUP CREATE "], ["rich", "XGROUP CREATE s "], ["rich", "XGROUP CREATE s g "], ["rich", "XGROUP CREATE s g $ "], ["rich", "XGROUP CREATE s g $ M"], ["rich", "XGROUP CREATE s g $ MKSTREAM "],
  ["rich", "BLPOP "], ["rich", "BLPOP a "], ["rich", "BLPOP a b "], ["rich", "LMPOP 2 "], ["rich", "LMPOP 2 a "], ["rich", "LMPOP 2 a b "], ["rich", "LMPOP 2 a b L"], ["rich", "LMPOP 2 a b LEFT "], ["rich", "LMPOP 2 a b LEFT C"],
  ["rich", "ZUNIONSTORE "], ["rich", "ZUNIONSTORE d "], ["rich", "ZUNIONSTORE d 2 "], ["rich", "ZUNIONSTORE d 2 a "], ["rich", "ZUNIONSTORE d 2 a b "], ["rich", "ZUNIONSTORE d 2 a b W"], ["rich", "ZUNIONSTORE d 2 a b WEIGHTS 1 "],
  ["rich", "ZUNIONSTORE d 2 a b AGGREGATE "], ["rich", "DEL "], ["rich", "DEL a "], ["rich", "MSET "], ["rich", "MSET k v "], ["rich", "MSET k v k2 "], ["rich", "MIGRATE h 1 "], ["rich", "MIGRATE h 1 k 0 1 KEYS "],
  ["rich", "JSON.GET "], ["rich", "JSON.GET k "], ["rich", "JSON.GET k INDENT "], ["rich", "JSON."], ["rich", "SET k v "], ["rich", "SET k v N"], ["rich", "SET k v EX 10 "], ["rich", "SET k v NX GET "], ["rich", "set K nx"], ["rich", "sEt"],
  ["rich", "SCAN 0 "], ["rich", "SCAN 0 MATCH x "], ["rich", "SCAN 0 M"], ["rich", "ZADD z "], ["rich", "ZADD z N"], ["rich", "ZADD z NX "], ["rich", "ZADD z CH "], ["rich", "XREAD "], ["rich", "XREAD STREAMS "], ["rich", "XREAD STREAMS a "],
  ["rich", "XREAD STREAMS a b "], ["rich", "ODD "], ["rich", "ODD x MODE "], ["rich", "MEMORY "], ["rich", "MEMORY USAGE "], ["rich", "MEMORY USAGE k "], ["rich", "MEMORY USAGE k S"], ["rich", "C"], ["rich", "S"], ["rich", "X"],
  ["rich", "GET\nCLIENT L"], ["rich", "PING\n\n  BLPOP a"], ["empty", "GET"], ["empty", "GET "], ["empty", ""], ["empty", "VGET k "],
];

const splitCursor = (spec) => {
  const at = spec.indexOf("|");
  return at < 0 ? { text: spec, cursor: spec.length } : { text: spec.slice(0, at) + spec.slice(at + 1), cursor: at };
};

const parsedDocs = (name) => docsMod.parseRedisCommandDocumentation(DOC_SETS[name]);

function completionCases() {
  const parsed = Object.fromEntries(Object.keys(DOC_SETS).map((name) => [name, parsedDocs(name)]));
  const cases = CASES.map(([docs, spec]) => {
    const { text, cursor } = splitCursor(spec);
    const input = { commands: parsed[docs], keys: KEYS };
    return {
      docs,
      text,
      cursor,
      context: plain(completionMod.getRedisCompletionContext(text, cursor, input)),
      items: plain(completionMod.buildRedisCompletionItems(text, cursor, input)),
    };
  });

  const TAKES = [
    ["module", "GET", 0, []], ["module", "GET", 1, []], ["module", "GET", 1, ["k"]], ["module", "get", 0, []], ["module", "PING", 0, []], ["module", "NOPE", 0, []], ["module", undefined, 0, []], ["module", "", 0, []],
    ["rich", "DEL", 0, []], ["rich", "DEL", 1, ["a"]], ["rich", "DEL", 2, ["a", "b"]], ["rich", "DEL", 5, ["a", "b", "c", "d", "e"]],
    ["rich", "BLPOP", 0, []], ["rich", "BLPOP", 1, ["a"]], ["rich", "BLPOP", 1, ["a", "b"]], ["rich", "BLPOP", 2, ["a", "b"]], ["rich", "BLPOP", 2, ["a", "b", "5"]], ["rich", "BLPOP", 3, ["a", "b", "c"]],
    ["rich", "MSET", 0, []], ["rich", "MSET", 1, ["k"]], ["rich", "MSET", 2, ["k", "v"]], ["rich", "MSET", 3, ["k", "v", "k2"]], ["rich", "MSET", 4, ["k", "v", "k2", "v2"]],
    ["rich", "LMPOP", 0, []], ["rich", "LMPOP", 1, ["2"]], ["rich", "LMPOP", 2, ["2", "a"]], ["rich", "LMPOP", 3, ["2", "a", "b"]], ["rich", "LMPOP", 4, ["2", "a", "b", "LEFT"]], ["rich", "LMPOP", 1, ["x"]], ["rich", "LMPOP", 1, ["0"]],
    ["rich", "ZUNIONSTORE", 0, []], ["rich", "ZUNIONSTORE", 1, ["d"]], ["rich", "ZUNIONSTORE", 2, ["d", "2"]], ["rich", "ZUNIONSTORE", 3, ["d", "2", "a"]], ["rich", "ZUNIONSTORE", 4, ["d", "2", "a", "b"]], ["rich", "ZUNIONSTORE", 5, ["d", "2", "a", "b", "WEIGHTS"]],
    ["rich", "XREAD", 0, []], ["rich", "XREAD", 1, ["STREAMS"]], ["rich", "XREAD", 2, ["COUNT", "5"]], ["rich", "XREAD", 3, ["COUNT", "5", "STREAMS"]], ["rich", "XREAD", 1, ["STREAMS"]], ["rich", "XREAD", 2, ["STREAMS", "a"]],
    ["rich", "XREAD", 3, ["STREAMS", "a", "b"]], ["rich", "XREAD", 4, ["STREAMS", "a", "b", "0"]], ["rich", "XREAD", 5, ["streams", "a", "b", "0", "0"]],
    ["rich", "MIGRATE", 0, []], ["rich", "MIGRATE", 2, ["h", "1"]], ["rich", "MIGRATE", 3, ["h", "1", "k"]], ["rich", "MIGRATE", 6, ["h", "1", "k", "0", "1", "KEYS"]], ["rich", "MIGRATE", 7, ["h", "1", "k", "0", "1", "KEYS", "a"]],
    ["rich", "MIGRATE", 8, ["h", "1", "", "0", "1", "keys", "a", "b"]], ["rich", "OBJECT ENCODING", 0, []], ["rich", "OBJECT ENCODING", 1, ["k"]], ["rich", "OBJECT", 0, []], ["rich", "XGROUP CREATE", 0, []], ["rich", "XGROUP CREATE", 1, ["s"]],
    ["rich", "MEMORY USAGE", 0, []], ["rich", "JSON.GET", 0, []], ["rich", "JSON.GET", 1, ["k"]], ["rich", "ZADD", 0, []], ["rich", "ZADD", 1, ["z"]],
  ];
  const takesKey = TAKES.map(([docs, commandName, argumentIndex, argsBefore]) => ({
    docs,
    commandName,
    argumentIndex,
    argsBefore,
    result: completionMod.takesKeyArgument(commandName, { commands: parsed[docs] }, argumentIndex, argsBefore),
  }));

  const AUTO_OPEN = [
    ["", 0], ["g", 1], ["GET", 3], ["GET ", 4], ["GET\n", 4], ["GET\r", 4], ["GET\r\n", 5], ["a:b", 3], ["a*", 2], ["a.b", 3], ["a-b", 3], ["a_b", 3], ["a\t", 2], ["a;", 2], ["a,", 2], ['a"', 2], ["(", 1], ["é", 1],
    ["日本", 2], ["GET", 0], ["GET", 99], ["a ", 2], ["a b", 1], ["a b", 2],
  ].map(([text, cursor]) => ({ text, cursor, result: completionMod.shouldAutoOpenRedisCompletion(text, cursor) }));

  return {
    keys: KEYS,
    docSets: DOC_SETS,
    cases,
    takesKey,
    autoOpen: AUTO_OPEN,
    validFor: completionMod.getRedisCompletionResultValidFor().source,
  };
}

// ---------------------------------------------------------------------------- diagnostics
const SOURCES = [
  "GET k", "get k", "SET k v", "PING", "", "   ", "\n\n", "GET k\nSET k v", "GET k\n\n\nSET k v", "# note", "-- note", "  # indented note", "  -- indented", "GET k # not a comment", "NOPE", "nope a b", "FOO bar",
  "GET", "GET a b", "GET k extra extra", "SET k", "SET k v", "SET k v EX 10", "DEL", "DEL a", "DEL a b c", "PING a", "PING a b", "FLUSHALL", "flushdb", "FLUSHALL ASYNC", "SHUTDOWN", "KEYS *", "KEYS", "SELECT 1", "MONITOR",
  "EVAL \"return 1\" 0", "SCRIPT FLUSH", "CONFIG GET *", "CONFIG SET maxmemory 1", "CONFIG NOPE", "CONFIG", "CLIENT LIST", "CLIENT KILL x", "XGROUP CREATE s g $", "XGROUP", "OBJECT ENCODING k", "MEMORY USAGE k", "JSON.GET k",
  'SET k "a b', "SET k 'a b", 'GET "k', '"', "'x", 'SET k "a b" v', "SET 'k k' v", "GET k;", "GET k ;", "GET ;", "; GET k", "GET k\r\nSET k v\r\n", "GET k\r\nNOPE\r\n", "\r\n\r\nNOPE", "  GET  k  ", "\tGET\tk",
  "SET é ü", "SET é ü\nNOPE", "日本 x\nGET", "SET é \"a b", "NOPÉ", "日本 x", 'SET "日本 x', "é NOPE", "GET k\nNOPE\nSET k\nFLUSHALL\nDEL a\n# c\n\n'x", "UNLINK", "DEBUG SLEEP 0", "RENAME a", "RENAME a b", "RENAME a b c", "HELLO", "QUIT", "LOLWUT",
];

const SHOULD_RUN = [
  ["", 0], ["   ", 2], ["\n", 1], ["GET", 3], ["GET", 2], ["GET", 0], ["GET ", 4], ["GET k", 5], ["  GET", 5], ["  GET ", 6], ["\tGET", 4], ["GET k\nSE", 8], ["GET k\nSET ", 10], ["GET k\n", 6], ["GET k\n  ", 8], ["GET k\nSE", 5], ["GET k\nSE", 6],
  ["PING\n", 5], ["x", 1], ["x", 0], ["日本", 2], ["日本 ", 3], ["GET k", 5], ["GET k", 99], ["GET\r\nSE", 7],
];

function diagnostics() {
  const cases = SOURCES.map((source) => {
    const marks = diagnosticsMod.buildRedisSyntaxDiagnostics(source).map((d) => ({
      line: d.span.start_line,
      startColumn: d.span.start_column,
      endColumn: d.span.end_column,
      message: d.message,
      severity: d.severity,
      // The offsets lib/sql/semantic/diagnostics.ts turns the span into. A `\r\n` source drifts there by one per line
      // (a CodeMirror document never contains `\r`), so it has no range.
      range: source.includes("\r") ? undefined : plain(sqlTextSpanToOffsetRange(source, d.span)),
    }));
    return { source, marks };
  });
  const shouldRun = SHOULD_RUN.map(([source, cursor]) => ({ source, cursor, result: diagnosticsMod.shouldRunRedisDiagnostics(source, cursor) }));
  return { cases, shouldRun };
}

export function completionSections() {
  return {
    tokenizer: tokenizer(),
    completionCases: completionCases(),
    diagnostics: diagnostics(),
    sourceHashes: Object.fromEntries(COMPLETION_SOURCES.map((path) => [path, sha256(read(path))])),
  };
}
