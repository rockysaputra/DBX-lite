#!/usr/bin/env node
// Records how Vue's Redis value codecs behave, as replayable cases for the GPUI port
// (crates/dbx-gpui/tests/redis_codec.rs; plan docs/superpowers/plans/2026-11-24-gpui-p5-3-redis-values.md
// Task 2). Later P5.3 tasks append their own sections (the auto-refresh helpers, the presentation helpers ...).
// Paths are relative to apps/desktop/src:
//
// - Section `base64`: lib/redis/codec/base64.ts `decodeBase64RedisValue` over the cases of base64.spec.ts
//   (`spec` names the test) and 40 hand cases. A call that throws (`"ab="` passes the pattern, `atob` rejects
//   it, and Vue has no catch: R8) records `{"throws": true}`; Rust answers `None` there.
// - Sections `gzipMagic`, `compressionInputs` and `compression`: lib/redis/codec/compression.ts
//   `isGzipMagic` and `decompressRedisValue`. Inputs are built here with node:zlib from 30 payloads (each as
//   gzip, zlib and raw deflate) and named in `compressionInputs`; a case is `{input: <name>, options, result}`.
//   Texts above 2048 chars are recorded as `textSha256` + `textBytes` (SHA-256 of the UTF-8 text) to keep the
//   fixture small. The 64 MiB case of compression.spec.ts is not recorded (the Rust test builds it with flate2).
//   The compressed bytes come from this Node's zlib: a Node upgrade can change them and `--check` then asks for
//   a regeneration.
// - Section `parseFloat`: JS `parseFloat` over 45 strings (R11). `result` is `String(number)`, `"-0"` for
//   negative zero.
// - Sections `msgpack` and `knownDivergences`: lib/redis/codec/msgpack.ts `decodeMsgpack` over msgpack.spec.ts
//   and about 150 hand and fuzz cases. A record is `{name, input, result}` with `result` null or
//   `{formattedText, valueJson}` (`JSON.stringify(value)`). A case whose decoded text holds a lone surrogate
//   (a short `str` with a bad 3-byte sequence) cannot be a Rust `String` (R9): it is listed in
//   `knownDivergences` with its input only and the replay skips it.
//
// - Sections `find`, `searchHelpers` and `jsonDraft` (P5.3 Task 3): lib/common/textContentSearch.ts
//   `findTextContentMatches` (matches recorded as substrings and code-point starts: Vue offsets are UTF-16),
//   `textContentSearchStatus`, `nextTextContentSearchMatchIndex`, and the draft helpers of RedisValueViewer.vue
//   (`formatJsonText`, `jsonDraftForEditor`, `jsonDraftBaseline`, `jsonDraftPairForEditor`,
//   `convertJsonDraftAcrossMode`, `jsonDraftForSave`, compiled from the SFC) plus `normalizeRedisJsonDraft`,
//   over 40 inputs in both unicode modes.
//
// - Section `zset` (P5.3 Task 6): RedisValueViewer.vue `zsetScoreValue` and `isValidZsetScore` over 40 score strings
//   (`scoreValue` results are `String(number)`, `"-0"` for negative zero; `validScore` booleans) and the
//   `sortedZsetItems` comparator over 15 score lists in both directions (`asc` and `desc` are item indices).
//
// Uint8Array values are `{"$bytes": "<base64>"}`; NaN and Infinity in `parseFloat` results are strings.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/redis-value-parity.mjs [--check]
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { deflateRawSync, deflateSync, gzipSync } from "node:zlib";
import { encode } from "@msgpack/msgpack";
import { ROOT, SRC, evalSfcDeclaration, importVue, sfcDeclaration, sfcScript, sha256, writeOrCheck } from "./parity-harness.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/redis-value-parity.json");
const SCRIPT = "scripts/gpui/redis-value-parity.mjs";

const b64 = await importVue("lib/redis/codec/base64.ts");
const cmp = await importVue("lib/redis/codec/compression.ts");
const msg = await importVue("lib/redis/codec/msgpack.ts");
const arModule = await importVue("lib/redis/redisAutoRefresh.ts");
const serverMetricsModule = await importVue("lib/database/serverMetrics.ts");
const searchModule = await importVue("lib/common/textContentSearch.ts");
const safeJson = await importVue("lib/common/safeJsonFormat.ts");
const presentation = await importVue("lib/redis/redisValuePresentation.ts");

const utf8 = (text) => new TextEncoder().encode(text);
const bytesOf = (...parts) => Uint8Array.from(parts.flatMap((p) => (typeof p === "number" ? [p] : typeof p === "string" ? [...utf8(p)] : [...p])));
const asBytes = (u8) => ({ $bytes: Buffer.from(u8).toString("base64") });
const fileText = (path) => readFileSync(path, "utf8");
const sha = (text) => sha256(text);

/** The test titles of a spec file, checked against the ones this generator restates. */
function specTitles(path) {
  return [...fileText(join(SRC, path)).matchAll(/^\s*it\(\s*"([^"]+)"/gm)].map((m) => m[1]);
}
function assertSpec(path, expected) {
  const found = specTitles(path);
  const same = found.length === expected.length && found.every((title, i) => title === expected[i]);
  if (!same) throw new Error(`${path}: the spec's tests changed; restate them in ${SCRIPT}.\n  found:    ${JSON.stringify(found)}\n  expected: ${JSON.stringify(expected)}`);
}

// ---------------------------------------------------------------------------------------------
// base64
// ---------------------------------------------------------------------------------------------
const B64_SPEC = "lib/redis/codec/__tests__/base64.spec.ts";
assertSpec(B64_SPEC, ["decodes padded and unpadded base64 text", "ignores wrapping newlines", "rejects plain text that is not clean base64"]);

function base64Case(name, input, spec) {
  const data = typeof input === "string" ? utf8(input) : input;
  const record = { name, input: asBytes(data) };
  if (spec) record.spec = spec;
  try {
    record.result = b64.decodeBase64RedisValue(data);
  } catch (error) {
    record.throws = true;
    record.error = String(error?.name ?? error);
  }
  return record;
}

function base64Fixture() {
  const s = (title) => `base64.spec.ts > ${title}`;
  const cases = [
    base64Case("spec padded", "eyJpZCI6MX0=", s("decodes padded and unpadded base64 text")),
    base64Case("spec unpadded", "eyJpZCI6MX0", s("decodes padded and unpadded base64 text")),
    base64Case("spec wrapped newline", "eyJpZA\n==", s("ignores wrapping newlines")),
    base64Case("spec plain text", "hello world!", s("rejects plain text that is not clean base64")),
    base64Case("spec brace", "{", s("rejects plain text that is not clean base64")),
    base64Case("spec empty", "", s("rejects plain text that is not clean base64")),
  ];
  const hand = [
    ["padded one byte", "YQ=="],
    ["unpadded one byte", "YQ"],
    ["padded two bytes", "YWI="],
    ["unpadded two bytes", "YWI"],
    ["three bytes", "YWJj"],
    ["ab= throws in atob (R8)", "ab="],
    ["ab== is fine", "ab=="],
    ["single char", "a"],
    ["len % 4 == 1", "abcde"],
    ["len % 4 == 1 with padding", "abc=="],
    ["too much padding", "YQ==="],
    ["padding only", "===="],
    ["one pad only", "="],
    ["trailing non-zero bits", "YR"],
    ["trailing non-zero bits padded", "YR=="],
    ["trailing non-zero two-byte bits", "YWJ"],
    ["plus slash alphabet", "+/+/"],
    ["plus slash decoded to bytes", "+/8="],
    ["url-safe alphabet rejected", "-_-_"],
    ["underscore rejected", "ab_d"],
    ["CRLF wrapped", "YWJj\r\nZGVm\r\n"],
    ["CR only", "YWJj\rZGVm"],
    ["leading newline", "\nYWJj"],
    ["only newlines", "\r\n\r\n"],
    ["space inside rejected", "YWJj ZGVm"],
    ["tab rejected", "YWJj\tZGVm"],
    ["padding in the middle", "YQ==YQ=="],
    ["equals then letter", "YQ=a"],
    ["utf-8 multi-byte payload", Buffer.from("héllo wörld ✓ 你好 😀").toString("base64")],
    ["utf-8 multi-byte payload unpadded", Buffer.from("héllo wörld ✓ 你好 😀").toString("base64").replace(/=+$/, "")],
    ["invalid utf-8 payload", Buffer.from([0x61, 0xff, 0xfe, 0x62]).toString("base64")],
    ["truncated utf-8 payload", Buffer.from([0xe4, 0xbd]).toString("base64")],
    ["bom prefixed payload", Buffer.from("﻿hello").toString("base64")],
    ["two boms prefixed payload", Buffer.from("﻿﻿hello").toString("base64")],
    ["nul bytes payload", Buffer.from([0, 0, 0, 0x41]).toString("base64")],
    ["json payload", Buffer.from('{"id":1,"name":"x"}').toString("base64")],
    ["long payload", Buffer.from("x".repeat(3000)).toString("base64")],
    ["bom in the stored text", "﻿YWJj"],
    ["non-ascii stored text", "YWJjé"],
    ["non-breaking space", "YWJj "],
  ];
  for (const [name, input] of hand) cases.push(base64Case(name, input));
  cases.push(base64Case("invalid utf-8 stored bytes", Uint8Array.from([0x59, 0x57, 0xff, 0x6a])));
  cases.push(base64Case("bom bytes then base64", bytesOf(0xef, 0xbb, 0xbf, "YWJj")));
  if (cases.length < 46) throw new Error("base64: fewer cases than planned");
  return cases;
}

// ---------------------------------------------------------------------------------------------
// compression
// ---------------------------------------------------------------------------------------------
const CMP_SPEC = "lib/redis/codec/__tests__/compression.spec.ts";
assertSpec(CMP_SPEC, [
  "detects the gzip header",
  "rejects non-gzip payloads",
  "decompresses gzip via magic detection",
  "decompresses zlib-wrapped deflate",
  "does not auto-detect raw deflate from a valid raw-deflate stream",
  "rejects arbitrary binary that happens to be a valid raw-deflate stream",
  "decompresses raw deflate only when the algorithm is explicitly requested",
  "forces a single algorithm when requested, bypassing magic detection",
  "reports corrupt data without throwing",
  "reports corrupt for plain text that is not compressed",
  "reports corrupt for empty input",
  "enforces the output cap during decompression for high-ratio input",
  "allows output up to exactly the cap",
  "respects the shared default cap constant",
  "honors a custom cap below the default",
]);

const PNG_BINARY = Uint8Array.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0xff, 0, 0xff, 0, 1, 2, 3, 0x7f, 0x80, 0xc0, 0xe0, 0xfe]);

/** mulberry32: a small seeded PRNG, so the fuzz inputs are the same on every run. */
function prng(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function randomBytes(seed, length) {
  const next = prng(seed);
  return Uint8Array.from({ length }, () => Math.floor(next() * 256));
}

const PAYLOADS = [
  ["ascii", utf8("hello world")],
  ["json", utf8('{"a":1,"b":[1,2,3],"c":{"d":null}}')],
  ["cjk", utf8("你好，世界。数据库管理工具")],
  ["emoji", utf8("😀🎉🚀 emoji 👨‍👩‍👧")],
  ["bom prefixed", utf8("﻿bom text")],
  ["two boms", utf8("﻿﻿x")],
  ["invalid utf-8", Uint8Array.from([0x61, 0xff, 0xfe, 0x62, 0xc3])],
  ["truncated 3-byte", Uint8Array.from([0xe4, 0xbd])],
  ["empty", new Uint8Array(0)],
  ["single byte", utf8("a")],
  ["newlines", utf8("line one\nline two\r\nline three\n")],
  ["png header", PNG_BINARY],
  ["nul bytes", Uint8Array.from([0, 0, 0, 0x41, 0])],
  ["latin1 text", utf8("café résumé naïve")],
  ["replacement char", utf8("a�b")],
  ["tabs and controls", utf8("a\tb\u0001\u007f")],
  ["lorem 4k", utf8("Lorem ipsum dolor sit amet, consectetur adipiscing elit. ".repeat(75))],
  ["random 300 bytes", randomBytes(7, 300)],
  ["random 1500 bytes", randomBytes(11, 1500)],
  ["zeros 1024", new Uint8Array(1024)],
  ["zeros 1023", new Uint8Array(1023)],
  ["zeros 9 bytes", new Uint8Array(9)],
  ["zeros 65535", new Uint8Array(65535)],
  ["zeros 65536", new Uint8Array(65536)],
  ["zeros 65537", new Uint8Array(65537)],
  ["zeros 200000", new Uint8Array(200000)],
  ["repeated block 1 MiB", utf8("0123456789abcdef".repeat(65536))],
  ["cjk 100k", utf8("数据库".repeat(33000))],
  ["json 70k", utf8(`{"items":[${Array.from({ length: 4000 }, (_, i) => `{"id":${i},"v":"x${i % 7}"}`).join(",")}]}`)],
  ["bom then invalid", Uint8Array.from([0xef, 0xbb, 0xbf, 0xff, 0x41])],
];
if (PAYLOADS.length !== 30) throw new Error(`compression: expected 30 payloads, have ${PAYLOADS.length}`);

const FORMATS = [
  ["gzip", (data) => new Uint8Array(gzipSync(data)), "gzip"],
  ["zlib", (data) => new Uint8Array(deflateSync(data)), "zlib"],
  ["raw", (data) => new Uint8Array(deflateRawSync(data)), "deflate"],
];

const textRecord = (text) =>
  text.length > 2048 ? { textSha256: createHash("sha256").update(text, "utf8").digest("hex"), textBytes: Buffer.byteLength(text, "utf8") } : { text };

const resultRecord = (result) => (result.ok ? { ok: true, algorithm: result.algorithm, ...textRecord(result.text) } : { ok: false, reason: result.reason });

async function compressionFixture() {
  const s = (title) => `compression.spec.ts > ${title}`;
  const inputs = {};
  const cases = [];
  const addInput = (id, data) => {
    inputs[id] = asBytes(data);
    return id;
  };
  async function run(name, input, options = {}, spec) {
    const record = { name, input, options };
    if (spec) record.spec = spec;
    const data = Buffer.from(inputs[input].$bytes, "base64");
    Object.assign(record, resultRecord(await cmp.decompressRedisValue(new Uint8Array(data), options)));
    // `result` keys sit flat next to the case so a replay reads one object.
    cases.push(record);
  }

  // The cases of compression.spec.ts (the 64 MiB one is the Rust test's).
  const gz = (text) => new Uint8Array(gzipSync(text));
  const zl = (text) => new Uint8Array(deflateSync(text));
  const raw = (data) => new Uint8Array(deflateRawSync(data));
  await run("spec gzip magic", addInput("spec:gzip a:1", gz('{"a":1}')), {}, s("decompresses gzip via magic detection"));
  await run("spec zlib", addInput("spec:zlib hello world", zl("hello world")), {}, s("decompresses zlib-wrapped deflate"));
  await run("spec raw not auto-detected", addInput("spec:raw payload", raw("raw deflate payload")), {}, s("does not auto-detect raw deflate from a valid raw-deflate stream"));
  await run("spec binary raw not auto-detected", addInput("spec:raw png", raw(PNG_BINARY)), {}, s("rejects arbitrary binary that happens to be a valid raw-deflate stream"));
  const explicit = addInput("spec:raw explicit", raw("explicit raw deflate payload"));
  await run("spec raw auto", explicit, {}, s("decompresses raw deflate only when the algorithm is explicitly requested"));
  await run("spec raw forced", explicit, { algorithm: "deflate" }, s("decompresses raw deflate only when the algorithm is explicitly requested"));
  const forceGz = addInput("spec:gzip data", gz("gzip data"));
  const forceZl = addInput("spec:zlib data", zl("zlib data"));
  await run("spec gzip as zlib", forceGz, { algorithm: "zlib" }, s("forces a single algorithm when requested, bypassing magic detection"));
  await run("spec zlib as gzip", forceZl, { algorithm: "gzip" }, s("forces a single algorithm when requested, bypassing magic detection"));
  await run("spec gzip as gzip", forceGz, { algorithm: "gzip" }, s("forces a single algorithm when requested, bypassing magic detection"));
  await run("spec zlib as zlib", forceZl, { algorithm: "zlib" }, s("forces a single algorithm when requested, bypassing magic detection"));
  await run("spec corrupt gzip header", addInput("spec:1f8b00", Uint8Array.from([0x1f, 0x8b, 0, 0, 0])), {}, s("reports corrupt data without throwing"));
  await run("spec plain text", addInput("spec:plain", utf8("just plain text")), {}, s("reports corrupt for plain text that is not compressed"));
  await run("spec empty", addInput("spec:empty", new Uint8Array(0)), {}, s("reports corrupt for empty input"));
  const zeros = addInput("spec:gzip zeros 1024", new Uint8Array(gzipSync(new Uint8Array(1024))));
  await run("spec exactly the cap", zeros, { maxOutputBytes: 1024 }, s("allows output up to exactly the cap"));
  await run("spec one under the cap", zeros, { maxOutputBytes: 1023 });
  await run("spec custom cap 8", addInput("spec:gzip small payload", gz("small payload")), { maxOutputBytes: 8 }, s("honors a custom cap below the default"));
  for (const [name, algorithm, make] of [
    ["gzip", undefined, (d) => new Uint8Array(gzipSync(d))],
    ["zlib", undefined, (d) => new Uint8Array(deflateSync(d))],
    ["deflate", "deflate", (d) => new Uint8Array(deflateRawSync(d))],
  ]) {
    const id = addInput(`spec:${name} zeros 4 MiB`, make(new Uint8Array(4 * 1024 * 1024)));
    await run(`spec high ratio ${name} cap 1024`, id, { ...(algorithm ? { algorithm } : {}), maxOutputBytes: 1024 }, s("enforces the output cap during decompression for high-ratio input"));
  }

  // 30 payloads x 3 formats: auto, each forced algorithm, and the cap boundaries.
  for (const [label, payload] of PAYLOADS) {
    for (const [format, build, own] of FORMATS) {
      const id = addInput(`${format}:${label}`, build(payload));
      const forced = format === "raw" ? { algorithm: "deflate" } : {};
      await run(`${format} ${label} auto`, id, {});
      for (const algorithm of ["gzip", "zlib", "deflate"]) await run(`${format} ${label} forced ${algorithm}`, id, { algorithm });
      for (const [capLabel, cap] of [["0", 0], ["8", 8], ["len-1", payload.length - 1], ["len", payload.length], ["len+1", payload.length + 1]]) {
        if (cap < 0) continue;
        await run(`${format} ${label} cap ${capLabel}`, id, { ...forced, maxOutputBytes: cap });
      }
    }
  }

  // Broken streams.
  const block = utf8("0123456789abcdef".repeat(65536));
  const big = { gzip: new Uint8Array(gzipSync(block)), zlib: new Uint8Array(deflateSync(block)), raw: new Uint8Array(deflateRawSync(block)) };
  const small = { gzip: gz("hello broken streams"), zlib: zl("hello broken streams"), raw: raw("hello broken streams") };
  for (const [format, , own] of FORMATS) {
    const forced = { algorithm: own };
    const truncated = addInput(`${format}:truncated small`, small[format].slice(0, small[format].length - 5));
    await run(`${format} truncated stream`, truncated, forced);
    await run(`${format} truncated stream auto`, truncated, {});
    const garbage = addInput(`${format}:trailing garbage`, bytesOf(small[format], 0xde, 0xad, 0xbe, 0xef));
    await run(`${format} trailing garbage`, garbage, forced);
    await run(`${format} trailing garbage auto`, garbage, {});
    const zeroPad = addInput(`${format}:trailing zeros`, bytesOf(small[format], 0, 0, 0, 0));
    await run(`${format} trailing zeros`, zeroPad, forced);
    // A truncated and a damaged stream with a lot of output before the break: the cap and the 64 KiB chunks decide.
    const bigTruncated = addInput(`${format}:truncated 1 MiB`, big[format].slice(0, Math.floor(big[format].length * 0.7)));
    const bigDamaged = big[format].slice();
    bigDamaged[bigDamaged.length - 10] ^= 0xff;
    const damagedId = addInput(`${format}:damaged tail 1 MiB`, bigDamaged);
    for (const cap of [undefined, 1000, 65536, 65537, 70000, 500000]) {
      const options = cap === undefined ? forced : { ...forced, maxOutputBytes: cap };
      await run(`${format} truncated 1 MiB cap ${cap ?? "default"}`, bigTruncated, options);
      await run(`${format} damaged tail 1 MiB cap ${cap ?? "default"}`, damagedId, options);
    }
  }
  // Two gzip members, trailing zeros, a member then junk, a bad CRC, a bad length, a bad header.
  const first = new Uint8Array(gzipSync("first "));
  const second = new Uint8Array(gzipSync("second"));
  const twoMembers = addInput("gzip:two members", bytesOf(first, second));
  await run("gzip two members", twoMembers, {});
  await run("gzip two members forced", twoMembers, { algorithm: "gzip" });
  await run("gzip two members cap 8", twoMembers, { maxOutputBytes: 8 });
  await run("gzip two members cap 11", twoMembers, { maxOutputBytes: 11 });
  await run("gzip two members cap 12", twoMembers, { maxOutputBytes: 12 });
  const memberThenZeros = addInput("gzip:member then zero member", bytesOf(first, 0, 0, 0, 0, second));
  await run("gzip member, zeros, member", memberThenZeros, {});
  const memberThenJunk = addInput("gzip:member then junk", bytesOf(first, 0x01, 0x02, 0x03));
  await run("gzip member then junk", memberThenJunk, {});
  const badCrc = new Uint8Array(gzipSync("crc check"));
  badCrc[badCrc.length - 8] ^= 0xff;
  await run("gzip bad crc", addInput("gzip:bad crc", badCrc), {});
  const badLength = new Uint8Array(gzipSync("length check"));
  badLength[badLength.length - 1] ^= 0xff;
  await run("gzip bad length", addInput("gzip:bad isize", badLength), {});
  const badMethod = new Uint8Array(gzipSync("method"));
  badMethod[2] = 7;
  await run("gzip bad method", addInput("gzip:bad method", badMethod), {});
  await run("gzip magic only", addInput("gzip:1f8b only", Uint8Array.from([0x1f, 0x8b])), {});
  await run("gzip magic only forced", addInput("gzip:1f8b only", Uint8Array.from([0x1f, 0x8b])), { algorithm: "gzip" });
  await run("zlib header only", addInput("zlib:789c only", Uint8Array.from([0x78, 0x9c])), {});
  await run("zlib header only forced", addInput("zlib:789c only", Uint8Array.from([0x78, 0x9c])), { algorithm: "zlib" });
  await run("one byte", addInput("junk:one byte", Uint8Array.from([0x78])), {});
  await run("one byte forced deflate", addInput("junk:one byte", Uint8Array.from([0x78])), { algorithm: "deflate" });
  const badAdler = new Uint8Array(deflateSync("adler check"));
  badAdler[badAdler.length - 1] ^= 0xff;
  await run("zlib bad adler", addInput("zlib:bad adler", badAdler), {});
  const noHeaderZlib = new Uint8Array(deflateSync("header check"));
  noHeaderZlib[1] ^= 0x01;
  await run("zlib bad header check", addInput("zlib:bad header", noHeaderZlib), {});
  await run("zlib forced deflate (header read as data)", addInput("zlib:data", zl("deflate over zlib")), { algorithm: "deflate" });
  await run("gzip forced deflate", addInput("gzip:data", gz("deflate over gzip")), { algorithm: "deflate" });
  await run("plain text forced deflate", addInput("plain:text", utf8("just plain text")), { algorithm: "deflate" });
  await run("random bytes auto", addInput("junk:random 64", randomBytes(3, 64)), {});
  await run("random bytes forced deflate", addInput("junk:random 64", randomBytes(3, 64)), { algorithm: "deflate" });
  await run("dictionary flag zlib", addInput("zlib:fdict", Uint8Array.from([0x78, 0xbb, 0, 0, 0, 1, 3, 0, 0, 0, 0, 1])), {});

  const gzipMagic = [
    ["gzip stream", gz("hello")],
    ["zlib header", Uint8Array.from([0x78, 0x9c, 0x01, 0x00])],
    ["empty", new Uint8Array(0)],
    ["one byte 1f", Uint8Array.from([0x1f])],
    ["1f 8b", Uint8Array.from([0x1f, 0x8b])],
    ["1f 8a", Uint8Array.from([0x1f, 0x8a])],
    ["1e 8b", Uint8Array.from([0x1e, 0x8b])],
    ["8b 1f", Uint8Array.from([0x8b, 0x1f])],
  ].map(([name, data]) => ({ name, input: asBytes(data), result: cmp.isGzipMagic(data) }));

  return { gzipMagic, inputs, cases, defaultMax: cmp.REDIS_DECOMPRESS_MAX_OUTPUT_BYTES };
}

// ---------------------------------------------------------------------------------------------
// parseFloat (R11; P5.3 Task 6 reuses it)
// ---------------------------------------------------------------------------------------------
const numberText = (n) => (Object.is(n, -0) ? "-0" : String(n));

function parseFloatFixture() {
  const inputs = [
    "1.5abc", ".5", "5.", "-", "0x10", "  7", "Infinity", "-Infinity", "1e3", "1e", "", "1e3x", "+.5", "1_0", "\t7", "١٢", "-0", "+0", "0.1", "1e400", "-1e400", "1e-400",
    "123456789012345678901234567890", "1.7976931348623157e308", "5e-324", ".e5", "e5", "+", "++1", "--1", "infinity", "Infinityx", "+Infinity", " 7", "﻿ 7", " 7", "\u00857",
    "0.0000001", "1e21", "007", "1.2.3", "- 1", "٣", "NaN", "1e+5", "1E-2", "  -3.25e2xyz",
  ];
  if (inputs.length < 40) throw new Error("parseFloat: fewer than 40 inputs");
  return inputs.map((input) => ({ input, result: numberText(parseFloat(input)) }));
}

// ---------------------------------------------------------------------------------------------
// msgpack
// ---------------------------------------------------------------------------------------------
const MSG_SPEC = "lib/redis/codec/__tests__/msgpack.spec.ts";
assertSpec(MSG_SPEC, ["decodes objects, arrays, and scalars", "rejects empty and corrupt payloads instead of guessing"]);

/** True when a string, or a key, anywhere in `value` holds a lone surrogate. */
function hasLoneSurrogate(value) {
  const stack = [value];
  while (stack.length) {
    const current = stack.pop();
    if (typeof current === "string") {
      if (!current.isWellFormed()) return true;
    } else if (Array.isArray(current)) {
      stack.push(...current);
    } else if (current && typeof current === "object") {
      for (const [key, item] of Object.entries(current)) {
        if (!key.isWellFormed()) return true;
        stack.push(item);
      }
    }
  }
  return false;
}

function msgpackFixture() {
  const records = [];
  const divergences = [];
  const add = (name, input, spec) => {
    const data = typeof input === "string" ? utf8(input) : input;
    let detail = null;
    try {
      detail = msg.decodeMsgpack(data);
    } catch (error) {
      throw new Error(`msgpack ${name}: decodeMsgpack threw (it must return null): ${error}`);
    }
    if (detail && hasLoneSurrogate(detail.value)) {
      divergences.push({ name, input: asBytes(data), reason: "lone surrogate: a Rust String cannot hold it (R9)" });
      return;
    }
    const record = { name, input: asBytes(data), result: detail ? { formattedText: detail.formattedText, valueJson: JSON.stringify(detail.value) } : null };
    if (spec) record.spec = spec;
    records.push(record);
  };
  const s = (title) => `msgpack.spec.ts > ${title}`;

  add("spec object", encode({ task: "add", value: 3 }), s("decodes objects, arrays, and scalars"));
  add("spec array", encode(["hello", 1, null, true]), s("decodes objects, arrays, and scalars"));
  add("spec string", encode("plain"), s("decodes objects, arrays, and scalars"));
  add("spec empty", new Uint8Array(0), s("rejects empty and corrupt payloads instead of guessing"));
  add("spec c1", Uint8Array.from([0xc1]), s("rejects empty and corrupt payloads instead of guessing"));

  // Scalars.
  for (const [name, value] of [
    ["nil", null], ["true", true], ["false", false], ["zero", 0], ["one", 1], ["fixint max", 127], ["uint8", 128], ["uint8 max", 255], ["uint16", 256], ["uint16 max", 65535], ["uint32", 65536],
    ["uint32 max", 4294967295], ["uint64 low", 4294967296], ["neg one", -1], ["neg fixint min", -32], ["int8", -33], ["int8 min", -128], ["int16", -129], ["int16 min", -32768], ["int32", -32769],
    ["int32 min", -2147483648], ["int64", -2147483649], ["float 1.5", 1.5], ["float 0.1", 0.1], ["float 1e21", 1e21], ["float 1e-7", 1e-7], ["float max", Number.MAX_VALUE], ["float tiny", 5e-324],
    ["safe max", Number.MAX_SAFE_INTEGER], ["safe min", Number.MIN_SAFE_INTEGER], ["NaN", NaN], ["Infinity", Infinity], ["-Infinity", -Infinity], ["empty string", ""], ["empty array", []], ["empty map", {}],
  ]) add(`scalar ${name}`, encode(value));
  const raw = (...parts) => bytesOf(...parts);
  add("scalar float64 -0", raw(0xcb, 0x80, 0, 0, 0, 0, 0, 0, 0));
  add("scalar int64 2^53", raw(0xcf, 0x00, 0x20, 0, 0, 0, 0, 0, 0));
  add("scalar int64 2^53+1", raw(0xcf, 0x00, 0x20, 0, 0, 0, 0, 0, 0x01));
  add("scalar int64 2^53+3", raw(0xcf, 0x00, 0x20, 0, 0, 0, 0, 0, 0x03));
  add("scalar uint64 max", raw(0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff));
  add("scalar int64 min", raw(0xd3, 0x80, 0, 0, 0, 0, 0, 0, 0));
  add("scalar int64 max", raw(0xd3, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff));
  add("scalar int64 -1", raw(0xd3, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff));
  add("scalar int64 small positive", raw(0xd3, 0, 0, 0, 0, 0, 0, 0x01, 0x00));
  add("scalar uint64 as int", raw(0xcf, 0, 0, 0, 0, 0, 0, 0, 0x07));
  add("scalar float32 1.5", raw(0xca, 0x3f, 0xc0, 0, 0));
  add("scalar float32 0.1", raw(0xca, 0x3d, 0xcc, 0xcc, 0xcd));
  add("scalar float32 NaN", raw(0xca, 0x7f, 0xc0, 0, 0));
  add("scalar float32 Infinity", raw(0xca, 0x7f, 0x80, 0, 0));
  add("scalar float32 -0", raw(0xca, 0x80, 0, 0, 0));
  add("scalar float32 max", raw(0xca, 0x7f, 0x7f, 0xff, 0xff));

  // Strings.
  for (const length of [0, 1, 31, 32, 255, 256, 65535, 65536]) add(`string ${length} bytes`, encode("a".repeat(length)));
  add("string multi-byte", encode("héllo 你好 😀"));
  add("string 201 bytes multi-byte", encode("é".repeat(100) + "ab"));
  add("string with bom short", raw(0xa5, 0xef, 0xbb, 0xbf, 0x61, 0x62));
  add("string with bom long", raw(0xd9, 205, 0xef, 0xbb, 0xbf, "a".repeat(202)));
  add("string with nul", raw(0xa3, 0x61, 0x00, 0x62));
  add("string control chars", encode("a\u0001\u001f\u007f\"\\\n\t"));
  add("string with U+2028", encode("a b"));
  add("string json looking", encode('{"a":1}'));

  // `str` with invalid UTF-8: the lax decoder up to 200 bytes, the lossy TextDecoder above.
  const strOf = (data) => {
    const header = data.length < 32 ? [0xa0 | data.length] : data.length < 256 ? [0xd9, data.length] : [0xda, data.length >> 8, data.length & 0xff];
    return bytesOf(header, data);
  };
  const withByteAt = (length, byte, atEnd = true) => {
    const data = new Uint8Array(length).fill(0x61);
    data[atEnd ? length - 1 : 0] = byte;
    return data;
  };
  for (const length of [1, 2, 31, 32, 199, 200, 201, 300]) {
    add(`str invalid ff at end, ${length} bytes`, strOf(withByteAt(length, 0xff)));
    add(`str invalid ff at start, ${length} bytes`, strOf(withByteAt(length, 0xff, false)));
  }
  add("str stray ff", raw(0xa3, 0x61, 0xff, 0x62));
  add("str stray continuation 80", raw(0xa3, 0x61, 0x80, 0x62));
  add("str truncated 2-byte lead at end", raw(0xa2, 0x61, 0xc3));
  add("str truncated 3-byte", raw(0xa2, 0xe2, 0x82));
  add("str truncated 3-byte then more data", raw(0x92, 0xa2, 0xe2, 0x82, 0x05));
  add("str truncated 3-byte in array tail", raw(0x91, 0xa1, 0xe2));
  add("str truncated 4-byte", raw(0xa3, 0xf0, 0x9f, 0x98));
  add("str truncated 4-byte then data", raw(0x92, 0xa3, 0xf0, 0x9f, 0x98, 0x07));
  add("str bad 4-byte f8", raw(0xa4, 0xf8, 0x80, 0x80, 0x80));
  add("str 4-byte above U+10FFFF", raw(0xa4, 0xf4, 0x90, 0x80, 0x80));
  add("str 4-byte overlong", raw(0xa4, 0xf0, 0x80, 0x80, 0x80));
  add("str valid 4-byte emoji", raw(0xa4, 0xf0, 0x9f, 0x98, 0x80));
  add("str 3-byte surrogate d800 (lone)", raw(0xa3, 0xed, 0xa0, 0x80));
  add("str 3-byte surrogate pair halves", raw(0xa6, 0xed, 0xa0, 0x80, 0xed, 0xb0, 0x80));
  add("str 3-byte overlong", raw(0xa3, 0xe0, 0x80, 0x80));
  add("str 3-byte lead bit 16", raw(0xa3, 0xef, 0xbf, 0xbf));
  add("str 2-byte overlong", raw(0xa2, 0xc0, 0x80));
  add("str only continuation bytes", raw(0xa3, 0x80, 0x80, 0x80));
  add("str f5 lead", raw(0xa4, 0xf5, 0x80, 0x80, 0x80));
  add("str fe ff", raw(0xa2, 0xfe, 0xff));
  add("str 200 bytes mixed invalid", strOf(Uint8Array.from({ length: 200 }, (_, i) => (i % 5 === 0 ? 0xc3 : i % 7 === 0 ? 0xff : 0x61))));
  add("str 201 bytes mixed invalid", strOf(Uint8Array.from({ length: 201 }, (_, i) => (i % 5 === 0 ? 0xc3 : i % 7 === 0 ? 0xff : 0x61))));

  // bin.
  add("bin valid utf-8", raw(0xc4, 3, "abc"));
  add("bin empty", raw(0xc4, 0));
  add("bin invalid utf-8", raw(0xc4, 2, 0xff, 0xfe));
  add("bin bom", raw(0xc4, 5, 0xef, 0xbb, 0xbf, 0x61, 0x62));
  add("bin truncated utf-8", raw(0xc4, 2, 0xe4, 0xbd));
  add("bin16", raw(0xc5, 0x00, 0x03, "xyz"));
  add("bin32", raw(0xc6, 0, 0, 0, 2, 0x80, 0x81));
  add("bin in array", raw(0x92, 0xc4, 1, 0x61, 0xc4, 1, 0xff));
  add("bin in map value", raw(0x81, 0xa1, 0x6b, 0xc4, 1, 0xff));
  add("bin truncated length", raw(0xc4));
  add("bin shorter than length", raw(0xc4, 5, 0x61));

  // ext.
  add("ext timestamp 32", raw(0xd6, 0xff, 0, 0, 0, 1));
  add("ext timestamp 64", raw(0xd7, 0xff, 0, 0, 0, 0, 0, 0, 0, 1));
  add("ext timestamp 96", raw(0xc7, 12, 0xff, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1));
  add("ext timestamp bad width 2", raw(0xd5, 0xff, 0, 1));
  add("ext timestamp bad width 1", raw(0xd4, 0xff, 1));
  add("ext timestamp bad width 5", raw(0xc7, 5, 0xff, 0, 0, 0, 0, 1));
  add("ext timestamp in array", raw(0x92, 0xd6, 0xff, 0, 0, 0, 1, 0x05));
  add("ext timestamp as map value", raw(0x81, 0xa1, 0x74, 0xd6, 0xff, 0, 0, 0, 1));
  add("ext timestamp as map key", raw(0x81, 0xd6, 0xff, 0, 0, 0, 1, 0x01));
  add("ext 5 text", raw(0xd4, 5, 0x61));
  add("ext 5 invalid utf-8", raw(0xd4, 5, 0xff));
  add("ext 5 empty", raw(0xc7, 0, 5));
  add("ext 5 two bytes", raw(0xd5, 5, 0x68, 0x69));
  add("ext 5 sixteen bytes", raw(0xd8, 5, "0123456789abcdef"));
  add("ext -2", raw(0xd4, 0xfe, 0x61));
  add("ext 127", raw(0xd4, 0x7f, 0x61));
  add("ext -128", raw(0xd4, 0x80, 0x61));
  add("ext 0", raw(0xd4, 0x00, 0x61));
  add("ext16", raw(0xc8, 0x00, 0x02, 0x09, 0x68, 0x69));
  add("ext32", raw(0xc9, 0, 0, 0, 1, 0x09, 0x68));
  add("ext as map key", raw(0x81, 0xd4, 5, 0x61, 0x01));
  add("ext truncated", raw(0xd6, 0x05, 0x01));
  add("ext truncated type", raw(0xd4));

  // Maps and keys.
  add("map integer keys in wire order", raw(0x84, 0x02, 0x01, 0x0a, 0x02, 0xa1, 0x61, 0x03, 0x01, 0x04));
  add("map string integer keys", raw(0x84, 0xa1, 0x32, 1, 0xa2, 0x31, 0x30, 2, 0xa1, 0x61, 3, 0xa1, 0x31, 4));
  add("map spec order example", encode({ "2": 1, "10": 2, a: 3, "1": 4 }));
  add("map duplicate number and string key", raw(0x82, 0x01, 0x01, 0xa1, 0x31, 0x02));
  add("map duplicate string key", raw(0x83, 0xa1, 0x61, 1, 0xa1, 0x62, 2, 0xa1, 0x61, 3));
  add("map duplicate index key", raw(0x83, 0x05, 1, 0x03, 2, 0x05, 3));
  add("map float key 1.5", raw(0x81, 0xcb, 0x3f, 0xf8, 0, 0, 0, 0, 0, 0, 0x01));
  add("map float key -0", raw(0x81, 0xcb, 0x80, 0, 0, 0, 0, 0, 0, 0, 0x01));
  add("map float32 key", raw(0x81, 0xca, 0x3f, 0xc0, 0, 0, 0x01));
  add("map float key NaN", raw(0x81, 0xcb, 0x7f, 0xf8, 0, 0, 0, 0, 0, 0, 0x01));
  add("map float key Infinity", raw(0x81, 0xcb, 0x7f, 0xf0, 0, 0, 0, 0, 0, 0, 0x01));
  add("map float key 1e21", raw(0x81, 0xcb, 0x44, 0x4b, 0x1a, 0xe4, 0xd6, 0xe2, 0xef, 0x50, 0x01));
  add("map negative key", raw(0x82, 0xff, 1, 0xd0, 0x80, 2));
  add("map uint64 max key", raw(0x81, 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01));
  add("map index boundary keys", raw(0x84, 0xce, 0xff, 0xff, 0xff, 0xff, 1, 0xce, 0xff, 0xff, 0xff, 0xfe, 2, 0x00, 3, 0xa1, 0x61, 4));
  add("map string index boundary keys", encode(Object.fromEntries([["4294967295", 1], ["4294967294", 2], ["0", 3], ["01", 4], ["a", 5]])));
  add("map empty string key", raw(0x81, 0xa0, 0x01));
  add("map long key 17 bytes", raw(0x81, 0xb1, "k".repeat(17), 0x01));
  add("map long key 201 bytes", raw(0x81, 0xd9, 201, "k".repeat(201), 0x01));
  add("map key invalid utf-8", raw(0x81, 0xa2, 0x61, 0xff, 0x01));
  add("map key lone surrogate", raw(0x81, 0xa3, 0xed, 0xa0, 0x80, 0x01));
  add("map bin key", raw(0x81, 0xc4, 0x01, 0x61, 0x01));
  add("map nil key", raw(0x81, 0xc0, 0x01));
  add("map true key", raw(0x81, 0xc3, 0x01));
  add("map array key", raw(0x81, 0x91, 0x01, 0x01));
  add("map empty array key", raw(0x81, 0x90, 0x01));
  add("map map key", raw(0x81, 0x81, 0x01, 0x01, 0x01));
  add("map empty map key", raw(0x81, 0x80, 0x01));
  add("map __proto__ key", raw(0x81, 0xa9, "__proto__", 0x01));
  add("map __proto__ value", raw(0x81, 0xa1, 0x6b, 0xa9, "__proto__"));
  add("map __proto__ in nested key", raw(0x81, 0xa1, 0x6b, 0x81, 0xa9, "__proto__", 0x01));
  add("map constructor key", raw(0x81, 0xab, "constructor", 0x01));
  add("map toString key", raw(0x81, 0xa8, "toString", 0x01));
  add("map nested", encode({ a: { b: { c: [1, { d: "x" }] } }, e: [] }));
  add("map16", raw(0xde, 0x00, 0x01, 0xa1, 0x61, 0x01));
  add("map32", raw(0xdf, 0, 0, 0, 1, 0xa1, 0x61, 0x01));
  add("map16 empty", raw(0xde, 0, 0));
  add("map32 empty", raw(0xdf, 0, 0, 0, 0));
  add("map short of pairs", raw(0x82, 0xa1, 0x61, 0x01));
  add("map key without value", raw(0x81, 0xa1, 0x61));
  add("map with 300 entries", encode(Object.fromEntries(Array.from({ length: 300 }, (_, i) => [`k${i}`, i]))));
  add("map with 20 integer-like keys reversed", raw(0xde, 0x00, 0x14, ...Array.from({ length: 20 }, (_, i) => [19 - i, i]).flat()));

  // Arrays.
  add("array16", raw(0xdc, 0x00, 0x02, 0x01, 0x02));
  add("array32", raw(0xdd, 0, 0, 0, 1, 0x01));
  add("array16 empty", raw(0xdc, 0, 0));
  add("array32 empty", raw(0xdd, 0, 0, 0, 0));
  add("array short", raw(0x93, 0x01, 0x02));
  add("array huge declared size", raw(0xdd, 0xff, 0xff, 0xff, 0xff, 0x01));
  add("map huge declared size", raw(0xdf, 0xff, 0xff, 0xff, 0xff, 0x01));
  add("str32 huge declared size", raw(0xdb, 0xff, 0xff, 0xff, 0xff, 0x61));
  add("bin32 huge declared size", raw(0xc6, 0xff, 0xff, 0xff, 0xff, 0x61));
  add("array of mixed", encode([1, "two", [3], { four: 4 }, null, true, 1.5, new Uint8Array([1, 2, 3])]));
  add("array of 300", encode(Array.from({ length: 300 }, (_, i) => i)));
  add("array 500 deep", Uint8Array.from([...new Array(500).fill(0x91), 0xc0]));
  add("array 20000 deep", Uint8Array.from([...new Array(20000).fill(0x91), 0xc0]));
  add("array 20000 deep unterminated", Uint8Array.from(new Array(20000).fill(0x91)));
  add("map 100 deep", Uint8Array.from([...Array.from({ length: 100 }, () => [0x81, 0xa1, 0x6b]).flat(), 0xc0]));

  // Trailing bytes, truncation, bad heads.
  add("trailing byte after scalar", raw(0x01, 0x02));
  add("trailing nil", raw(0xc0, 0xc0));
  add("trailing byte after array", raw(0x91, 0x01, 0x02));
  add("trailing zero", raw(0xa1, 0x61, 0x00));
  add("lone c1", raw(0xc1));
  add("c1 inside array", raw(0x92, 0x01, 0xc1));
  add("c1 as key", raw(0x81, 0xc1, 0x01));
  const composite = encode({ a: [1, 2, { b: "hi" }], c: "xyz", d: 1.5, e: null, f: new Uint8Array([0xff]) });
  add("composite complete", composite);
  for (let length = 1; length < composite.length; length++) add(`composite truncated to ${length}`, composite.slice(0, length));
  add("composite plus byte", bytesOf(composite, 0x00));

  // Fuzz: 40 seeded inputs, biased to start with a valid head.
  const next = prng(0x5eed);
  const heads = [0x80, 0x81, 0x82, 0x90, 0x91, 0x92, 0xa1, 0xa2, 0xa3, 0xc0, 0xc2, 0xc3, 0xc4, 0xca, 0xcb, 0xcc, 0xcd, 0xd0, 0xd4, 0xd9, 0xdc, 0xde];
  for (let n = 0; n < 40; n++) {
    const length = 1 + Math.floor(next() * 40);
    const data = Uint8Array.from({ length }, (_, i) => (i === 0 ? heads[Math.floor(next() * heads.length)] : Math.floor(next() * 256)));
    add(`fuzz ${n}`, data);
  }
  // Fuzz of valid documents with one flipped byte.
  for (let n = 0; n < 20; n++) {
    const data = composite.slice();
    data[Math.floor(next() * data.length)] = Math.floor(next() * 256);
    add(`fuzz flipped ${n}`, data);
  }
  return { records, divergences };
}

// ---------------------------------------------------------------------------------------------
// autoRefresh (P5.3 Task 1)
// ---------------------------------------------------------------------------------------------
const AR_SPEC = "lib/__tests__/redis/redisAutoRefresh.spec.ts";
assertSpec(AR_SPEC, [
  "returns decrement while a positive TTL remains",
  "stops decrementing after the TTL has reached zero",
  "accounts for time elapsed while countdown timers are paused",
  "preserves Redis sentinel values and clamps expired TTLs",
  "uses the default for invalid values and clamps arbitrary input to safe seconds",
  "returns the live countdown regardless of automatic network refresh",
  "does not flash back to the stale server TTL at zero",
  "returns live countdown while counting",
  "clamps an active countdown below zero instead of showing stale data",
  "keeps a last-confirmed positive TTL during the in-flight zero-countdown window",
  "uses the live positive countdown and preserves non-expiring server states",
]);

/** A JS number as JSON: NaN and the infinities are strings (Rust reads them back). */
const numberJson = (value) => (Number.isFinite(value) ? value : Number.isNaN(value) ? "NaN" : value > 0 ? "Infinity" : "-Infinity");

function autoRefreshFixture() {
  const ar = arModule;
  const sm = serverMetricsModule;
  const spec = (title) => `redisAutoRefresh.spec.ts > ${title}`;
  const clamp = "uses the default for invalid values and clamps arbitrary input to safe seconds";
  // normalizeRedisAutoRefreshInterval: the spec's four and 30 hand cases. `number` is what the function computes
  // with (`Number(input)` for a non-number), so the replay needs no JS coercion.
  const inputs = [
    ["invalid", spec(clamp)], [0, spec(clamp)], [1.9, spec(clamp)], [9999, spec(clamp)],
    ["abc"], [0.9], [3600.5], [Number.NaN], ["7"], [-3], [1], [2], [3], [5], [10], [3599.99], [3600], [3601], [1e9], [-0.5], [0.5],
    [Infinity], [-Infinity], ["  12  "], [""], ["1e2"], ["0x10"], [null], [undefined], [true], [false], [[]], [{}], ["7.9"], [Number.MAX_SAFE_INTEGER], [-0],
  ];
  const normalizeInterval = inputs.map(([input, from]) => {
    const number = typeof input === "number" ? input : Number(input);
    const record = { input: typeof input === "number" ? numberJson(input) : String(input), number: numberJson(number), result: ar.normalizeRedisAutoRefreshInterval(input) };
    if (from) record.spec = from;
    return record;
  });
  const countdownValue = [
    [60, 10000, 40000, "accounts for time elapsed while countdown timers are paused"],
    [5, 10000, 20000, "preserves Redis sentinel values and clamps expired TTLs"],
    [-1, 10000, 20000, "preserves Redis sentinel values and clamps expired TTLs"],
    [-2, 10000, 20000, "preserves Redis sentinel values and clamps expired TTLs"],
    [0, 10000, 20000], [60, 10000, 10000], [60, 10000, 10999], [60, 10000, 11000], [60, 10000, 5000], [60, 10000, 69999], [60, 10000, 70000],
    [1, 0, 999], [1, 0, 1000], [3600, 123456, 123457], [86400, 1700000000000, 1700000000001], [30, 1700000000999, 1700000030998],
  ].map(([serverTtl, observedAtMs, nowMs, title]) => {
    const record = { serverTtl, observedAtMs, nowMs, result: ar.computeTtlCountdownValue(serverTtl, observedAtMs, nowMs) };
    if (title) record.spec = spec(title);
    return record;
  });
  const displayTtl = [
    [3, 10, "returns the live countdown regardless of automatic network refresh"],
    [0, 5, "does not flash back to the stale server TTL at zero"],
    [5, 10, "returns live countdown while counting"],
    [1, 10, "returns live countdown while counting"],
    [-1, 10, "clamps an active countdown below zero instead of showing stale data"],
    [10, -1], [0, -1], [5, -2], [0, 0], [3, 0], [7, 7], [100, 5],
  ].map(([countdown, serverTtl, title]) => {
    const record = { countdown, serverTtl, result: ar.computeDisplayTtl(countdown, serverTtl) };
    if (title) record.spec = spec(title);
    return record;
  });
  const ttlForExpiryEdit = [
    [0, 5, "keeps a last-confirmed positive TTL during the in-flight zero-countdown window"],
    [-1, 5, "keeps a last-confirmed positive TTL during the in-flight zero-countdown window"],
    [3, 10, "uses the live positive countdown and preserves non-expiring server states"],
    [0, -1, "uses the live positive countdown and preserves non-expiring server states"],
    [0, -2, "uses the live positive countdown and preserves non-expiring server states"],
    [10, 10], [9, 10], [0, 0], [4, 0], [100, -1], [1, 1],
  ].map(([countdown, serverTtl, title]) => {
    const record = { countdown, serverTtl, result: ar.computeTtlForExpiryEdit(countdown, serverTtl) };
    if (title) record.spec = spec(title);
    return record;
  });
  const tick = [
    [10, "returns decrement while a positive TTL remains"],
    [1, "returns decrement while a positive TTL remains"],
    [0, "stops decrementing after the TTL has reached zero"],
    [-1, "stops decrementing after the TTL has reached zero"],
    [-2], [2], [3600],
  ].map(([countdown, title]) => {
    const record = { countdown, result: ar.computeTtlCountdownTick(countdown).type };
    if (title) record.spec = spec(title);
    return record;
  });
  // formatBytes (serverMetrics.ts:62-67), integers only: the viewer passes byte counts.
  const bytes = [0, 1, 2, 512, 1000, 1023, 1024, 1025, 1100, 1280, 1536, 1792, 2048, 10240, 102400, 1048575, 1048576, 1572864, 5242880, 1073741823, 1073741824, 1610612736, 1099511627775, 1099511627776, 1649267441664, 1125899906842624, 2251799813685248, Number.MAX_SAFE_INTEGER];
  const formatBytes = bytes.map((value) => ({ value, result: sm.formatBytes(value) }));
  return { normalizeInterval, countdownValue, displayTtl, ttlForExpiryEdit, tick, formatBytes };
}

// ---------------------------------------------------------------------------------------------
// find and jsonDraft (P5.3 Task 3)
// ---------------------------------------------------------------------------------------------
const RVV = "components/redis/RedisValueViewer.vue";

/** A matched range as the substring and its start in code points (Vue counts UTF-16 units). */
const codePoints = (text) => [...text].length;

function findFixture() {
  const s = searchModule;
  const many = "ab ".repeat(1500);
  const cases = [
    ["empty query", "abc", ""],
    ["empty text", "", "a"],
    ["plain", "foo bar foo", "foo"],
    ["case insensitive", "Foo FOO foo", "foo"],
    ["regex metacharacters are literal", "a.b a*b (a) [a] a+b a?b ^a$ a|b a\\b", ".*+?^$()[]|\\"],
    ["dot is not a wildcard", "axb a.b", "a.b"],
    ["overlapping matches advance past the match", "aaaa", "aa"],
    ["overlap three", "aaaaa", "aaa"],
    ["abab", "ababab", "aba"],
    ["limit", many, "ab", 1000],
    ["limit exactly at count", "x".repeat(10), "x", 10],
    ["limit below count", "x".repeat(10), "x", 3],
    ["limit zero", "xxx", "x", 0],
    ["dotted capital I with dot above only matches itself", "İ i I ı", "i"],
    ["capital dotted I query", "İ i I ı", "İ"],
    ["dotless i", "İ i I ı", "ı"],
    ["sharp s does not match ss", "ß ss SS ẞ", "ß"],
    ["ss does not match sharp s", "ß ss SS ẞ", "ss"],
    ["capital sharp s folds to sharp s", "ß ẞ", "ẞ"],
    ["long s folds to s", "ſ s S", "s"],
    ["final sigma folds to sigma", "σ ς Σ", "σ"],
    ["final sigma query", "σ ς Σ", "ς"],
    ["kelvin sign folds to k", "K k K", "k"],
    ["angstrom sign folds to a ring", "Å å Å", "å"],
    ["micro sign folds to mu", "µ μ Μ", "μ"],
    ["emoji", "a😀b😀😀c", "😀"],
    ["emoji run", "😀😀😀", "😀😀"],
    ["combining sequence", "é é", "e"],
    ["cjk", "你好,世界 你好", "你好"],
    ["greek upper", "ΑΒΓ αβγ", "αβγ"],
    ["cherokee", "Ꭰ ꭰ", "ꭰ"],
    ["newline in text", "a\nb\r\nc", "\n"],
    ["query longer than text", "ab", "abc"],
    ["whitespace query", "a b  c", " "],
    ["json text", '{"key": "Key", "KEY": 1}', "key"],
  ];
  return cases.map(([name, text, query, limit]) => {
    const matches = s.findTextContentMatches(text, query, limit ?? s.TEXT_CONTENT_SEARCH_MATCH_LIMIT);
    const record = {
      name,
      text,
      query,
      matches: matches.map((m) => ({ text: text.slice(m.start, m.end), startCp: codePoints(text.slice(0, m.start)) })),
    };
    if (limit !== undefined) record.limit = limit;
    return record;
  });
}

function searchHelperFixture() {
  const s = searchModule;
  const status = [];
  for (const [active, count, limited] of [[0, 0, false], [0, 0, true], [3, 0, false], [0, 1, false], [0, 5, false], [4, 5, false], [2, 1000, true], [0, 1000, false], [999, 1000, true]]) {
    status.push({ active, count, limited, result: s.textContentSearchStatus(active, count, limited) });
  }
  const next = [];
  for (const [current, delta, count] of [[0, 1, 0], [0, -1, 0], [0, 1, 1], [0, -1, 1], [0, 1, 3], [2, 1, 3], [0, -1, 3], [1, -1, 3], [1, 1, 3], [7, 1, 3]]) {
    next.push({ current, delta, count, result: s.nextTextContentSearchMatchIndex(current, delta, count) });
  }
  return { status, next, matchLimit: s.TEXT_CONTENT_SEARCH_MATCH_LIMIT, fullHighlightMax: s.TEXT_CONTENT_SEARCH_FULL_HIGHLIGHT_MAX_CHARS };
}

const JSON_DRAFT_INPUTS = [
  ["empty object", "{}"],
  ["empty array", "[]"],
  ["scalar", "42"],
  ["string scalar", '"hello"'],
  ["null", "null"],
  ["flat object", '{"a":1,"b":[1,2,3]}'],
  ["already pretty", '{\n  "a": 1,\n  "b": 2\n}'],
  ["duplicate members", '{"a":1,"a":2,"b":3,"a":4}'],
  ["duplicate nested", '{"x":{"k":1,"k":2},"x":{"k":3}}'],
  ["accent escape", '{"name":"caf\\u00e9"}'],
  ["accent literal", '{"name":"café"}'],
  ["mixed escapes", '{"a":"\\u00e9\\u4f60\\u597d","b":"\\n\\t\\"q\\""}'],
  ["ascii escape stays", '{"a":"\\u0041\\u007a"}'],
  ["control escape stays", '{"a":"\\u0001\\u001f"}'],
  ["astral pair", '{"e":"\\ud83d\\ude00"}'],
  ["lone high surrogate", '{"e":"\\ud83d"}'],
  ["lone low surrogate", '{"e":"\\ude00x"}'],
  ["reversed pair", '{"e":"\\ude00\\ud83d"}'],
  ["escaped key", '{"k\\u00e9y":1,"key":2}'],
  ["big integer", '{"id":12345678901234567890123}'],
  ["decimal text", '{"n":1.0,"m":1.50,"e":1E+5,"neg":-0.0}'],
  ["whitespace around", '  \n {"a" : 1 }  \n'],
  ["nested arrays", "[[1,[2,[3,[]]]],{}]"],
  ["slash escapes", '{"a":"\\/\\\\"}'],
  ["uppercase hex", '{"a":"\\u00E9\\u00C9"}'],
  ["string with brace", '{"a":"{\\"b\\":1}"}'],
  ["long string", JSON.stringify({ text: "x".repeat(3000), k: "é".repeat(50) })],
  ["invalid trailing comma", '{"a":1,}'],
  ["invalid single quote", "{'a':1}"],
  ["invalid truncated", '{"a":'],
  ["invalid empty", ""],
  ["invalid bare word", "hello"],
  ["invalid two values", "1 2"],
  ["invalid bad escape", '{"a":"\\q"}'],
  ["invalid short unicode", '{"a":"\\u12"}'],
  ["invalid control char", '{"a":"x\ty"}'],
  ["invalid unquoted key", "{a:1}"],
  ["invalid leading zero", "[01]"],
  ["invalid nan", "[NaN]"],
  ["bom prefix", '﻿{"a":1}'],
  ["crlf", '{\r\n"a":1,\r\n"b":2\r\n}'],
];

function jsonDraftFixture() {
  const script = sfcScript(RVV);
  const names = ["formatJsonText", "jsonDraftForEditor", "jsonDraftBaseline", "jsonDraftPairForEditor", "convertJsonDraftAcrossMode", "jsonDraftForSave"];
  // `sfcDeclaration`'s bracket scan stops at the `}` of an object return type, so these top-level functions are
  // cut at their closing `\n}` instead.
  const declaration = (name) => {
    const start = script.indexOf(`\nfunction ${name}(`);
    if (start < 0 || script.indexOf(`\nfunction ${name}(`, start + 1) >= 0) throw new Error(`${RVV}: expected one function ${name}`);
    return script.slice(start, script.indexOf("\n}\n", start) + 2);
  };
  const body = names.map(declaration).join("\n");
  const decodedFlag = { value: true };
  const api = evalSfcDeclaration(
    `${body}\nconst __api = { formatJsonText, jsonDraftForEditor, jsonDraftBaseline, jsonDraftPairForEditor, convertJsonDraftAcrossMode, jsonDraftForSave };`,
    "__api",
    { formatJsonSource: safeJson.formatJsonSource, decodeJsonUnicodeEscapes: safeJson.decodeJsonUnicodeEscapes, mapDisplayToRaw: safeJson.mapDisplayToRaw, redisJsonDecoded: decodedFlag },
    RVV,
  );
  const normalize = (text) => {
    const n = presentation.normalizeRedisJsonDraft(text);
    return n.ok ? { ok: true, compactText: n.compactText } : { ok: false };
  };
  const records = [];
  for (const [name, raw] of JSON_DRAFT_INPUTS) {
    for (const decoded of [false, true]) {
      decodedFlag.value = decoded;
      const pair = api.jsonDraftPairForEditor(raw);
      const normalized = normalize(raw);
      const compact = normalized.ok ? normalized.compactText : raw;
      // The drafts a user can hold: the clean baseline, the pasted text, an edit of the baseline, the compact text.
      const drafts = [pair.displayBaseline, raw, `${pair.displayBaseline} `, compact, pair.displayBaseline.replace(/1/, "7")];
      const record = {
        name,
        raw,
        decoded,
        formatText: api.formatJsonText(raw, decoded),
        forEditor: api.jsonDraftForEditor(raw, decoded),
        pair,
        normalize: normalized,
        baseline: api.jsonDraftBaseline(pair.rawBaseline, decoded),
        drafts: drafts.map((draft) => {
          const forSave = api.jsonDraftForSave(pair.rawBaseline, draft);
          return { draft, forSave, convert: api.convertJsonDraftAcrossMode(draft, pair.rawBaseline, decoded), normalizedDraft: normalize(forSave) };
        }),
      };
      if (!JSON.stringify(record).isWellFormed()) throw new Error(`jsonDraft: case "${name}" holds a lone surrogate character`);
      records.push(record);
    }
  }
  return records;
}

// ---------------------------------------------------------------------------------------------
// zset (P5.3 Task 6)
// ---------------------------------------------------------------------------------------------
const ZSET_SCORES = [
  "1", "-1", "0", "-0", "+0", "1.5", ".5", "5.", "-inf", "inf", "+inf", "-Inf", "+Inf", "INF", "Infinity", "-Infinity", "1e3", "1E-2", " 5 ", "\t7\n",
  "0x10", "0b11", "0o7", "0X1F", "", " ", "abc", "1,5", "NaN", "nan", "1_0", "1e", "--1", "+-1", "1e400", "-1e400", "12abc", " inf", "inf ", "0.1",
];

const ZSET_SORT_LISTS = [
  ["3", "1", "2"],
  ["1.5", "1.25", "1e1", "-5"],
  ["-inf", "inf", "0", "+inf"],
  ["abc", "1", "2"],
  ["NaN", "1"],
  ["0x10", "15", "17"],
  ["", "1", "-1"],
  [" 5 ", "4", "6"],
  ["1e3", "999", "1001"],
  ["2", "2", "1", "2"],
  ["-0", "0", "+0"],
  ["7"],
  [],
  ["1,5", "1.5", "2"],
  ["Infinity", "1", "-Infinity", "-inf"],
];

function zsetFixture() {
  const script = sfcScript(RVV);
  const cut = (start, end) => {
    const from = script.indexOf(start);
    if (from < 0 || script.indexOf(start, from + 1) >= 0) throw new Error(`${RVV}: expected one ${start}`);
    return script.slice(from, script.indexOf(end, from) + end.length);
  };
  const body = [
    cut("\nfunction zsetScoreValue(", "\n}\n"),
    cut("\nfunction isValidZsetScore(", "\n}\n"),
    cut("\nconst sortedZsetItems = computed", "\n});\n"),
  ].join("\n");
  const direction = { value: "asc" };
  const items = { value: [] };
  const api = evalSfcDeclaration(
    `${body}\nconst __api = { zsetScoreValue, isValidZsetScore, sortedZsetItems };`,
    "__api",
    { computed: (fn) => ({ get value() { return fn(); } }), redisKind: { value: "zset" }, zsetSortDir: direction, collectionItems: items },
    RVV,
  );
  const sorted = (scores, dir) => {
    direction.value = dir;
    items.value = scores.map((score, i) => ({ score, i }));
    return api.sortedZsetItems.value.map((item) => item.i);
  };
  return {
    scoreValue: ZSET_SCORES.map((input) => ({ input, result: numberText(api.zsetScoreValue(input)) })),
    validScore: ZSET_SCORES.map((input) => ({ input, result: api.isValidZsetScore(input) })),
    sort: ZSET_SORT_LISTS.map((scores) => ({ scores, asc: sorted(scores, "asc"), desc: sorted(scores, "desc") })),
  };
}

// ---------------------------------------------------------------------------------------------

export async function buildFixture() {
  const compression = await compressionFixture();
  const { records, divergences } = msgpackFixture();
  const lib = (path) => sha(fileText(join(SRC, path)));
  const dep = (path) => sha(fileText(join(ROOT, "node_modules", path)));
  return {
    generatedBy: SCRIPT,
    base64: base64Fixture(),
    gzipMagic: compression.gzipMagic,
    compressionInputs: compression.inputs,
    compression: compression.cases,
    compressionDefaultMax: compression.defaultMax,
    parseFloat: parseFloatFixture(),
    msgpack: records,
    knownDivergences: divergences,
    autoRefresh: autoRefreshFixture(),
    find: findFixture(),
    searchHelpers: searchHelperFixture(),
    jsonDraft: jsonDraftFixture(),
    zset: zsetFixture(),
    sourceHashes: {
      "lib/redis/codec/base64.ts": lib("lib/redis/codec/base64.ts"),
      "lib/redis/codec/compression.ts": lib("lib/redis/codec/compression.ts"),
      "lib/redis/codec/msgpack.ts": lib("lib/redis/codec/msgpack.ts"),
      [B64_SPEC]: lib(B64_SPEC),
      [CMP_SPEC]: lib(CMP_SPEC),
      [MSG_SPEC]: lib(MSG_SPEC),
      [AR_SPEC]: lib(AR_SPEC),
      "lib/redis/redisAutoRefresh.ts": lib("lib/redis/redisAutoRefresh.ts"),
      "lib/database/serverMetrics.ts": lib("lib/database/serverMetrics.ts"),
      "lib/common/textContentSearch.ts": lib("lib/common/textContentSearch.ts"),
      "lib/common/safeJsonFormat.ts": lib("lib/common/safeJsonFormat.ts"),
      "lib/redis/redisValuePresentation.ts": lib("lib/redis/redisValuePresentation.ts"),
      [RVV]: lib(RVV),
      "@msgpack/msgpack/src/Decoder.ts": dep("@msgpack/msgpack/src/Decoder.ts"),
      "@msgpack/msgpack/src/CachedKeyDecoder.ts": dep("@msgpack/msgpack/src/CachedKeyDecoder.ts"),
      "@msgpack/msgpack/src/timestamp.ts": dep("@msgpack/msgpack/src/timestamp.ts"),
      "@msgpack/msgpack/src/utils/utf8.ts": dep("@msgpack/msgpack/src/utils/utf8.ts"),
      "@msgpack/msgpack/src/utils/int.ts": dep("@msgpack/msgpack/src/utils/int.ts"),
      "pako/dist/pako.mjs": dep("pako/dist/pako.mjs"),
    },
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("redis-value-parity.mjs");
if (isMain) writeOrCheck(OUTPUT, await buildFixture(), SCRIPT);
