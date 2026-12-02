#!/usr/bin/env node
// Records how Vue's lossless JSON-source helpers behave, as replayable cases for the GPUI port
// (crates/dbx-gpui/tests/json_source.rs; plan docs/superpowers/plans/2026-11-24-gpui-p5-1-shared-widgets.md
// Task 1). Paths are relative to apps/desktop/src:
//
// - lib/common/safeJsonFormat.ts: `formatJsonSource`, `decodeJsonUnicodeEscapes`, `mapDisplayToRaw`.
// - `harvest`: every call the Vue spec lib/common/__tests__/safeJsonFormat.spec.ts makes into those three
//   (spec-harvest.mjs), plus hand cases in `format`, `decode` and `mapDisplayToRaw`.
//
// Each record is `{ fn, args, result }` or `{ fn, args, error: true }`. Error messages and positions are not
// recorded (Vue's positions are UTF-16 offsets, the Rust side's are byte offsets). `undefined` arguments are
// `null`.
//
// Section `valueView` (P5.1 Task 4; value_view.rs and hex_viewer.rs): the view half of
// lib/redis/redisValuePresentation.ts (`formatRedisMemberDetail` without the codec fields, the view
// helpers, `jsonToYamlText`, `jsonToXmlText`, `sanitizeRedisDisplayText`, `preferredRedisValueFormat`)
// and lib/dataGrid/binaryHexViewer.ts. Later P5.x plans add their own sections here.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/widgets-parity.mjs [--check]
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { ROOT, SRC, importVue, sha256, writeOrCheck } from "./parity-harness.mjs";
import { plain, prepareHarvest, runSpecs } from "./spec-harvest.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/widgets-parity.json");
const SCRIPT = "scripts/gpui/widgets-parity.mjs";
const MODULE = "lib/common/safeJsonFormat.ts";
const SPECS = ["lib/common/__tests__/safeJsonFormat.spec.ts"];
const RECORDED = new Set(["formatJsonSource", "decodeJsonUnicodeEscapes", "mapDisplayToRaw"]);

const RVP = "lib/redis/redisValuePresentation.ts";
const RVP_SPEC = "lib/__tests__/redis/redisValuePresentation.spec.ts";
const HEX = "lib/dataGrid/binaryHexViewer.ts";
// The view functions the Rust side replays; codecs, clipboard and key helpers stay in the spec unrecorded.
const RVP_RECORDED = ["formatRedisMemberDetail", "sanitizeRedisDisplayText", "preferredRedisValueFormat", "jsonToYamlText", "jsonToXmlText"];

const harvest = prepareHarvest({ [MODULE]: "all", [RVP]: RVP_RECORDED });
await harvest.loadReal();
const sjf = await importVue(MODULE);
const rvp = await importVue(RVP);
const hex = await importVue(HEX);
const { parseJsonPreservingLargeNumbers } = sjf;

const record = (fn, args) => {
  const entry = { fn, args: plain(args) };
  try {
    entry.result = plain(sjf[fn](...args));
  } catch {
    entry.error = true;
  }
  return entry;
};

// ---------------------------------------------------------------------------------------------
// format: 40 inputs, each minified and pretty-printed with 2 spaces
// ---------------------------------------------------------------------------------------------
const bigArray = `[${Array.from({ length: 5000 }, (_, i) => i * 7).join(",")}]`;

const FORMAT_INPUTS = [
  '{"a":1}',
  '{"a":{"b":{"c":{"d":[1,2,{"e":null}]}}}}',
  "{}",
  "[]",
  "{ }",
  "[ \n ]",
  '{"a":{},"b":[],"c":[[]],"d":{"e":{}}}',
  "-0",
  "[-0,0,-0.0,0e0]",
  "[1E+5,1e-5,1.5E10,2e0]",
  '"\\u0000"',
  '["\\u0000","\\u001f","\\u00e9","\\ud83d\\ude00"]',
  '{"k\\u0041":"v","k\\u0041":"w"}',
  '{"a":1,"a":2,"a":3}',
  '{"path":"C:\\\\Users\\\\x","q":"say \\"hi\\"","s":"\\/"}',
  "[1,\r\n2,\r\n3]",
  "\r\n\t {\r\n\t\"a\" :\t1 \r\n}\r\n",
  "  [ true , false , null ]  ",
  '{"a":1} trailing',
  '{"a":1}{"b":2}',
  "[1,2] ,",
  ",",
  "[1,]",
  '{"a":1,}',
  '{"name": }',
  "01",
  "[01]",
  "[1.]",
  "[.5]",
  "[+1]",
  "[1e]",
  "[nul]",
  "[nulll]",
  "[tru e]",
  "\"unterminated",
  '"bad \\x escape"',
  '"bad \\u12 escape"',
  '"raw\ncontrol"',
  "{'a':1}",
  bigArray,
  '{"unicode":"張三 😀","emoji":"\ud83d\ude00"}',
  '[87712409002717401,-87712409002717401,0.123456789012345678901234,1.234567890123456789e20,1e999]',
  "",
  "   ",
];
// 40 hand inputs (the generator asserts the count so the list cannot shrink unnoticed).
if (FORMAT_INPUTS.length < 40) throw new Error("widgets-parity: fewer than 40 format inputs");

const formatCases = FORMAT_INPUTS.flatMap((text) => [record("formatJsonSource", [text, undefined]), record("formatJsonSource", [text, 2])]);

// ---------------------------------------------------------------------------------------------
// decode: 20 inputs
// ---------------------------------------------------------------------------------------------
const DECODE_INPUTS = [
  '{"\\u59d3\\u540d":"\\u5f20\\u4e09"}',
  '{"e":"\\ud83d\\ude00"}',
  '{"a":"\\u0000\\u000a\\u005f"}',
  '{"text":"\\\\u5f20"}',
  '{"a":"\\\\\\u5f20"}',
  '{"a":"\\ud83d"}',
  '{"a":"\\ude00"}',
  '{"a":"\\ud83d\\u5f20"}',
  '{"a":"\\ud83d\\ud83d\\ude00"}',
  '{"v":"say \\"\\u5f20"}',
  '{"v":"say \\\\\\u5f20"}',
  '{"a":"x\\"y\\u4e2d","b":1}',
  '{"v":"say \\\\\\"\\u5f20"}',
  '{"a":"\\u00e9\\u00E9","b":"\\u0080"}',
  '["\\uD83D\\uDE00","\\uD83D\\uDE00\\uD83D\\uDE01"]',
  '\\u5f20 {"a":"\\u5f20"} \\u5f20',
  '{"unterminated":"\\u5f20',
  '{"trailing":"x\\',
  '{"short":"\\u5f2"}',
  '{"mixed":"\\u5f20 literal 張 \\n \\t \\/ \\u0041"}',
  '{"k\\u5f20":{"k\\u4e2d":["\\u5f20"]}}',
  "",
];
const decodeCases = DECODE_INPUTS.map((text) => record("decodeJsonUnicodeEscapes", [text]));

// ---------------------------------------------------------------------------------------------
// mapDisplayToRaw: [raw, display draft]; the drafts are typed as decoded text
// ---------------------------------------------------------------------------------------------
const MAP_PAIRS = [
  ['{"name":"\\u5f20","age":30}', '{"name":"张","age":31}'],
  ['{"a":"\\u5f20","b":"\\u4e2d"}', '{"a":"张","b":"文"}'],
  ['{"a":"\\u5f20"}', '{"a":"张","b":1}'],
  ['{"v":"hi"}', '{"v":"h\\\\i"}'],
  ['{"v":"a"}', '{"v":"a \\"b"}'],
  ['{"v":"a"}', '{"v":"a\\nb"}'],
  ['{"name":"\\u5f20","v":"a"}', '{"name":"张","v":"a\\\\b \\"c\\nd"}'],
  ['{"e":"\\ud83d\\ude00"}', '{"e":"x😀y"}'],
  ['{"e":"\\ud83d\\ude00"}', '{"e":"😁"}'],
  ['{"name":"\\u5f20"}', '{"name":"李四"}'],
  // deletions
  ['{"a":"\\u5f20\\u4e09","b":1}', '{"a":"张","b":1}'],
  ['{"a":"\\u5f20\\u4e09","b":1}', '{"a":"","b":1}'],
  ['{"a":"\\u5f20\\u4e09","b":1}', '{"b":1}'],
  ['{"a":"\\u5f20","b":"\\u4e2d"}', "{}"],
  // edits at both ends and in the middle of a multi-line document
  ['{\n  "a": "\\u5f20",\n  "b": [1, 2],\n  "c": "\\u4e2d"\n}', '{\n  "a": "张",\n  "b": [1, 2, 3],\n  "c": "中"\n}'],
  ['{\n  "a": "\\u5f20"\n}', '{\n  "a": "张",\n  "z": null\n}'],
  ['{\n  "a": "\\u5f20"\n}', '{\n  "z": null,\n  "a": "张"\n}'],
  // an escape the display keeps (ASCII control, unpaired surrogate, escaped backslash)
  ['{"a":"\\u0000\\u5f20"}', '{"a":"\\u0000张!"}'],
  ['{"a":"\\ud83d\\u5f20"}', '{"a":"\\ud83d张!"}'],
  ['{"a":"\\\\u5f20\\u4e2d"}', '{"a":"\\\\u5f20中!"}'],
  ['{"a":"\\"\\u5f20"}', '{"a":"\\"张!"}'],
  // draft equal to the baseline, empty sides
  ['{"a":"\\u5f20"}', '{"a":"张"}'],
  ["", ""],
  ["", '{"a":1}'],
  ['{"a":"\\u5f20"}', ""],
  // unicode that is literal in the raw source
  ['{"a":"張","b":"\\u5f20"}', '{"a":"張!","b":"张"}'],
  ['{"a":"😀","b":"\\ud83d\\ude01"}', '{"a":"😀😀","b":"😁"}'],
  // a repeated pattern (the diff may pick either alignment; the output is the same)
  ['["\\u5f20","\\u5f20","\\u5f20"]', '["张","张","张","张"]'],
  ['["\\u5f20","\\u5f20","\\u5f20"]', '["张","张"]'],
  // a draft that is not valid JSON still maps (callers validate afterwards)
  ['{"a":"\\u5f20"}', '{"a":"张"'],
];
const mapCases = MAP_PAIRS.map(([raw, draft]) => record("mapDisplayToRaw", [raw, draft]));

// ---------------------------------------------------------------------------------------------
// valueView
// ---------------------------------------------------------------------------------------------
const VIEWS = ["utf8", "ascii", "binary", "json", "unicodejson", "yaml", "xml", "hex", "base64"];
const b64 = (bytes) => Buffer.from(bytes).toString("base64");
const blob = (bytes, encoding) => ({ raw_base64: b64(bytes), encoding });
const utf8Blob = (text) => blob(Buffer.from(text, "utf8"), "utf8");
const ramp = (n, seed) => Uint8Array.from({ length: n }, (_, i) => (i * 37 + seed) & 255);
const kb = "0123456789abcdef".repeat(64);

// label, value (a string, a blob or a JSON value), allowJsonText
const DETAIL_INPUTS = [
  ["empty string", "", false],
  ["plain ascii", "plain-text", false],
  ["ascii with space", "hello world", false],
  ["cjk and emoji", "你好，世界 😀 ✓", false],
  ["control bytes", "send_message_to_esb\x06\x16\x06\x16send_message_to_esb", false],
  ["nul and c1", "a\x00b\u0085c\u009fd\x7fe", false],
  ["whitespace", "line1\nline2\tvalue\r\n", false],
  ["1kb ascii", kb, false],
  ["1kb cjk", "张三".repeat(341), false],
  ["json text, not allowed", '{"id":1}', false],
  ["json text", '{"id":1}', true],
  ["json nested", '{"a":1,"b":[1,2,{"c":null}],"d":{"e":{}},"f":[]}', true],
  ["json padded", '  {"a":"\\u5f20\\u4e09"}  ', true],
  ["json numbers", '{"big":87712409002717401,"f":18000.0,"neg0":-0,"e":1e400,"sci":1.234567890123456789e20,"E":1E5,"small":1e-7,"n":-12}', true],
  ["json array", "[1,2,3]", true],
  ["json scalar string", '"just a string"', true],
  ["json scalar number", "123", true],
  ["json scalar true", "true", true],
  ["json scalar null", "null", true],
  ["json integer keys", '{"b":1,"2":"c","0":"a","01":"d","1":"e","4294967295":"x","4294967294":"y"}', true],
  ["json invalid", '{"a":1', true],
  ["json unicode escapes", '{"emoji":"\\ud83d\\ude00","cjk":"張三","ctl":"\\u0000\\u001f","k\\u5f20":1}', true],
  ["json with bom", "﻿{\"a\":1}", true],
  ["json with nbsp", " [1] ", true],
  ["json duplicate keys", '{"a":1,"b":2,"a":3}', true],
  ["json yaml quoting", '{"port":"6379","t":"true","n":"null","s":"a b","c":"a:b","e":"","tilde":"~","-1":"x","q":"say \\"hi\\"","at":"@x","pct":"50%"}', true],
  ["json xml text", '{"q":"a < \\"b\\" & c","1st":"entry","":1,"a b":2,"x.y":3,"-z":4}', true],
  ["whitespace only", " \t\n ", true],
  ["blob binary java", blob(Buffer.from("rO0ABQ==", "base64"), "binary"), false],
  ["blob binary java text", blob(Buffer.from("rO0ABXQACHNvbWV0ZXh0", "base64"), "binary"), true],
  ["blob utf8 cjk", utf8Blob("你好"), false],
  ["blob utf8 json", utf8Blob('{"id":1}'), false],
  ["blob utf8 json allowed", utf8Blob('{"id":1}'), true],
  ["blob utf8 json big numbers", utf8Blob('{"id":87712409002717401,"f":1.50}'), true],
  ["blob utf8 text", utf8Blob("Ada"), false],
  ["blob utf8 text, json allowed", utf8Blob("Ada"), true],
  ["blob utf8 control bytes", blob(Buffer.from("send_message_to_esb\x06\x16", "latin1"), "utf8"), false],
  ["blob invalid utf8", blob([0xff, 0xfe, 0x41], "utf8"), false],
  ["blob invalid utf8 json allowed", blob([0x7b, 0xff, 0x7d], "utf8"), true],
  ["blob utf8 bom", blob([0xef, 0xbb, 0xbf, 0x68, 0x69], "utf8"), false],
  ["blob empty utf8", blob([], "utf8"), false],
  ["blob empty binary", blob([], "binary"), false],
  ["blob valid text marked binary", blob(Buffer.from("hello"), "binary"), false],
  ["blob backslash bytes", blob([0x5c, 0x41, 0x00, 0x7f, 0x20, 0x7e], "binary"), false],
  ["blob 300 bytes", blob(ramp(300, 11), "binary"), false],
  ["blob 1kb utf8", utf8Blob(kb), false],
  ["value object", { id: 1, name: "Ada", tags: ["redis", "db"], meta: { host: "localhost", port: 6379 }, empty: {}, items: [] }, false],
  ["value array", [1, "two", null, true, { a: [] }], false],
  ["value number", 42, false],
  ["value float", 1.5, false],
  ["value boolean", false, false],
  ["value null", null, false],
  ["value integer keys", { b: 1, 2: "c", 0: "a", 1: "e" }, false],
  ["value unicode", { name: "张三", emoji: "😀", ctl: "\u0001" }, false],
  ["value del and c1 chars", { s: "a\u0085b\u007f" }, false],
  ["value nested arrays", { rows: [{ a: 1, b: [{ c: 2 }] }, [1, [2, 3]], "x"], big: 1e21, small: 1e-7 }, false],
  ["ascii all printable", Array.from({ length: 95 }, (_, i) => String.fromCharCode(32 + i)).join(""), false],
  ["json with backslashes", '{"path":"C:\\\\Users\\\\x","q":"say \\"hi\\"","s":"\\/"}', true],
  ["json lowercase literal start", '{"a":"nullable","b":"True","c":"1st","d":"-"}', true],
  ["blob binary all bytes", blob(ramp(256, 0), "binary"), false],
  ["blob utf8 emoji", utf8Blob("😀 and 张三"), false],
];
if (DETAIL_INPUTS.length < 60) throw new Error(`widgets-parity: ${DETAIL_INPUTS.length} detail inputs, expected at least 60`);
const isBlobInput = (v) => v !== null && typeof v === "object" && "raw_base64" in v && "encoding" in v;
const inputKind = (v) => (typeof v === "string" ? "string" : isBlobInput(v) ? "blob" : "value");

/** The fields the Rust `ValueDetail` carries (no codec fields, no hex rows). */
function baseFields(detail) {
  return {
    availableFormats: detail.availableFormats,
    defaultFormat: detail.defaultFormat,
    rawLabel: detail.rawLabel,
    utf8Text: detail.utf8Text,
    asciiText: detail.asciiText,
    binaryText: detail.binaryText,
    base64Text: detail.base64Text,
    editable: detail.editable,
    binary: detail.binary,
    byteCount: detail.byteCount,
    text: detail.text,
    hasJson: Boolean(detail.json),
    jsonFormattedText: detail.json ? detail.json.formattedText : null,
  };
}

/** A blob's raw text is the escaped bytes for a binary blob (`redisBlobRawText`), not `detail.rawText`. */
const rawTextOf = (value, detail) => (isBlobInput(value) ? rvp.redisBlobRawText(value) : detail.rawText);

function viewTexts(detail) {
  const json = detail.json;
  return VIEWS.map((view) => {
    const canRender = rvp.canRenderRedisValueFormat(detail, view);
    let text = null;
    if (view === "utf8") text = detail.utf8Text;
    else if (view === "ascii") text = detail.asciiText;
    else if (view === "binary") text = detail.binaryText;
    else if (view === "base64") text = detail.base64Text;
    else if (json && view === "json") text = json.formattedText;
    else if (json && view === "unicodejson") text = rvp.unicodeRedisJsonText(json);
    else if (json && view === "yaml") text = rvp.jsonToYamlText(json.value);
    else if (json && view === "xml") text = rvp.jsonToXmlText(json.value);
    return { view, canRender, text };
  });
}

/** The fixture writer sorts object keys, so a JS value whose key order matters is stored as its JSON text. */
const asJson = (value) => ({ $json: JSON.stringify(value) });

const detailCases = DETAIL_INPUTS.map(([label, value, allowJsonText]) => {
  const detail = rvp.formatRedisMemberDetail(value, { allowJsonText });
  const kind = inputKind(value);
  return {
    label,
    kind,
    input: kind === "value" ? asJson(value) : plain(value),
    allowJsonText,
    detail: { ...baseFields(detail), rawText: rawTextOf(value, detail) },
    views: viewTexts(detail),
  };
});

// preferredRedisValueFormat: [input label, preference, allowJsonText]
const PREFERRED = [
  ["plain ascii", "hex", false],
  ["plain ascii", "base64", false],
  ["plain ascii", "ascii", false],
  ["plain ascii", "binary", false],
  ["plain ascii", "utf8", false],
  ["plain ascii", null, false],
  ["json text", "json", true],
  ["json text", "yaml", true],
  ["json text", "json", false],
  ["blob utf8 text", "hex", false],
  ["blob utf8 text", "base64", false],
  ["blob utf8 text", "binary", false],
  ["blob utf8 json allowed", "json", true],
  ["blob utf8 json allowed", "xml", true],
  ["blob binary java", "hex", false],
  ["blob binary java", "binary", false],
  ["blob binary java", "utf8", false],
  ["blob binary java", "json", false],
  ["value object", "yaml", false],
  ["value object", "hex", false],
  ["value number", "xml", false],
  ["blob invalid utf8", "base64", false],
];
const preferredCases = PREFERRED.map(([label, preferred, allowJsonText]) => {
  const entry = DETAIL_INPUTS.find(([l]) => l === label);
  if (!entry) throw new Error(`widgets-parity: no detail input ${label}`);
  return { label, preferred, allowJsonText, result: rvp.preferredRedisValueFormat(entry[1], preferred, { allowJsonText }) };
});

const SANITIZE_INPUTS = [
  "",
  "plain",
  "line1\nline2\tvalue\r\n",
  "before\u0085after",
  "a\x00b",
  "\x01\x02\x03",
  "tab\there",
  "del\x7fchar",
  "c1\u0080\u0081\u009f end",
  "普通文本\n下一行\t值\x00\x06\u0085结束",
  "emoji 😀 stays",
  " nbsp­ shy​ zwsp",
  "  line sep  ",
  "mixed \x1b[31mred\x1b[0m",
  "\r\n\r\n",
];
const sanitizeCases = SANITIZE_INPUTS.map((text) => ({ text, result: rvp.sanitizeRedisDisplayText(text) }));

// jsonToYamlText / jsonToXmlText, given as JSON text. `value` is the JS reading (JSON.parse: Number),
// `source` the lossless one (parseJsonPreservingLargeNumbers) the viewer uses for pasted JSON text.
const TREE_INPUTS = [
  '{"id":1,"name":"Ada","tags":["redis","db"],"meta":{"host":"localhost","port":6379},"empty":{},"items":[]}',
  '{"0":"a","b":1,"2":"c","01":"d","1":"e"}',
  '{"b":1,"4294967295":"x","4294967294":"y","10":"z","9":"w"}',
  "{}",
  "[]",
  "[[]]",
  "[{}]",
  '[{"a":1,"b":[{"c":2}]},[1,[2,3]],"x"]',
  '{"port":"6379","flag":"true","label":"hello world","none":"null"}',
  '{"a":"","b":"~","c":"-1","d":"1abc","e":"NULL","f":"True","g":"a:b","h":"#c","i":"x,y","j":"[a]","k":"{a}","l":"a&b","m":"*a","n":"?a","o":"|a","p":">a","q":"\'a","r":"\\"a","s":"%a","t":"@a","u":"`a","v":"tab\\there","w":"plain","x":"a-b","y":"-","z":"é"}',
  '{"":1,"a b":2,"x.y":3,"-z":4,"5":5,"_ok":6,"é":7,"a\\nb":8}',
  '{"q":"a < \\"b\\" & c","1st":"entry"}',
  '{"text":"<tag>&amp;</tag>","gt":">","amp":"&"}',
  '{"nested":{"list":[{"a":1},{"a":2}],"deep":{"deeper":{"deepest":[]}}}}',
  "[null,true,false,0,-1,1.5]",
  '{"n":null,"t":true,"f":false}',
  '{"big":87712409002717401,"f":18000.0,"neg0":-0,"e":1e400,"sci":1.234567890123456789e20,"E":1E5,"small":1e-7,"x":1.50,"y":0.1,"z":100}',
  "[1e21,1e-7,123456789012345678901234567890,0.000001,1e300]",
  '"scalar"',
  "42",
  "null",
  '{"a":[[],[[]],[{}]]}',
  '{"dup":1,"x":2,"dup":3}',
  '{"emoji":"😀","cjk":"张三","ctl":"\\u0001"}',
  '[{"k":"v"},{"k":"w"}]',
  '{"list":["a b","c:d",1,null]}',
];
if (TREE_INPUTS.length < 25) throw new Error("widgets-parity: fewer than 25 yaml/xml values");
const treeCases = TREE_INPUTS.map((text) => {
  const value = JSON.parse(text);
  const source = parseJsonPreservingLargeNumbers(text);
  return {
    json: text,
    value: { yaml: rvp.jsonToYamlText(value), xml: rvp.jsonToXmlText(value) },
    source: { yaml: rvp.jsonToYamlText(source), xml: rvp.jsonToXmlText(source) },
  };
});

const HEX_SIZES = [0, 1, 15, 16, 17, 300];
const hexCases = HEX_SIZES.map((n) => {
  const bytes = ramp(n, 5);
  return { size: n, bytesBase64: b64(bytes), rows: hex.buildBinaryHexViewRows(bytes) };
});

/** The view-function calls of the Vue spec (`redisValuePresentation.spec.ts`). */
async function harvestValueView() {
  const cases = await runSpecs([RVP_SPEC]);
  return cases
    .filter((c) => RVP_RECORDED.includes(c.fn))
    .map((c) => {
      // The value argument is JSON text when it is an object (key order, see `asJson`).
      const args = c.args.map((arg, i) => (i === 0 && arg !== null && typeof arg === "object" ? asJson(arg) : arg));
      const entry = { test: c.test, fn: c.fn, args };
      if (c.throws !== undefined) entry.error = true;
      else entry.result = c.fn === "formatRedisMemberDetail" ? baseFields(c.result) : c.result;
      return entry;
    });
}

export async function buildFixture() {
  const harvested = await runSpecs(SPECS);
  const spec = harvested
    .filter((c) => RECORDED.has(c.fn))
    .map((c) => {
      const entry = { test: c.test, fn: c.fn, args: c.args };
      if (c.throws !== undefined) entry.error = true;
      else entry.result = c.result;
      return entry;
    });
  const valueViewHarvest = await harvestValueView();
  return {
    generatedBy: SCRIPT,
    jsonSource: {
      harvest: spec,
      format: formatCases,
      decode: decodeCases,
      mapDisplayToRaw: mapCases,
    },
    valueView: {
      harvest: valueViewHarvest,
      details: detailCases,
      preferred: preferredCases,
      sanitize: sanitizeCases,
      tree: treeCases,
      hex: hexCases,
    },
    sourceHashes: {
      [MODULE]: sha256(readFileSync(join(SRC, MODULE), "utf8")),
      [SPECS[0]]: sha256(readFileSync(join(SRC, SPECS[0]), "utf8")),
      [RVP]: sha256(readFileSync(join(SRC, RVP), "utf8")),
      [RVP_SPEC]: sha256(readFileSync(join(SRC, RVP_SPEC), "utf8")),
      [HEX]: sha256(readFileSync(join(SRC, HEX), "utf8")),
    },
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("widgets-parity.mjs");
if (isMain) writeOrCheck(OUTPUT, await buildFixture(), SCRIPT);
