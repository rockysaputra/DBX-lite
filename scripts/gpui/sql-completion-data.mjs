#!/usr/bin/env node
// Exports the runtime data the GPUI SQL completion port (crates/dbx-gpui/src/sql/completion) reads
// from the Vue sources, so the Rust side never retypes a list (plan P2.8 Task 6):
// - the ClickHouse function registry in `searchClickHouseFunctions` order (`all()`, sorted by
//   `localeCompare`), plus the aggregate functions the combinator generator expands;
// - the keyword lists sqlCompletion.ts builds from @codemirror/lang-sql at load time
//   (ORACLE_SQL_KEYWORDS, SQL_ALIAS_KEYWORD_WORDS, SQLSERVER_IDENTIFIER_KEYWORDS);
// - sqlCompletion.ts's own keyword / function lists (`sc`), evaluated from its source in source
//   order, and sqlIdentifier.ts's reserved-word sets;
// - Cloudflare D1's common function names and the Doris signatures / docs;
// - `pinyinFirstLetters` for every Han code point in U+2E80..U+9FFF and U+F900..U+FAFF
//   (lib/common/pinyin.ts over pinyin-pro), as one letter per code point.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/sql-completion-data.mjs [--check]
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { ROOT, importVue, writeOrCheck } from "./parity-harness.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/src/sql/completion/data.json");
const SCRIPT = "scripts/gpui/sql-completion-data.mjs";

const words = (upper, ...sources) =>
  sources
    .flatMap((source) => (source ?? "").split(/\s+/))
    .filter((keyword) => /^[A-Za-z_][A-Za-z0-9_]*$/.test(keyword))
    .map((keyword) => (upper ? keyword.toUpperCase() : keyword.toLowerCase()));

/**
 * Evaluates a module-level `const NAME = <literal>;` initializer from a Vue source (an array, a
 * `new Set([...])`, a `new Map([...])` or an object), with `scope` providing the names it spreads.
 */
function sourceLiteral(source, name, scope = {}) {
  const match = new RegExp(`(?:^|\\n)(?:export )?const ${name}(?::[^=\\n]+)? = `).exec(source);
  if (!match) throw new Error(`${name} not found`);
  const from = match.index + match[0].length;
  let depth = 0;
  let quote = null;
  for (let index = from; index < source.length; index += 1) {
    const char = source[index];
    if (quote) {
      if (char === "\\") index += 1;
      else if (char === quote) quote = null;
      continue;
    }
    if (char === '"' || char === "'" || char === "`") quote = char;
    else if ("([{".includes(char)) depth += 1;
    else if (")]}".includes(char)) depth -= 1;
    else if (char === ";" && depth === 0) {
      const expression = source.slice(from, index).replace(/new (Set|Map)<[^>]*>\(/g, "new $1(");
      return Function(...Object.keys(scope), `"use strict"; return (${expression});`)(...Object.values(scope));
    }
  }
  throw new Error(`${name} is not closed`);
}

const list = (value) => (value instanceof Set ? [...value] : value instanceof Map ? [...value.entries()] : value);

function definitionView(definition) {
  const out = { name: definition.name, kind: definition.kind, category: definition.category, signatures: definition.signatures.map((signature) => signature.parameterGroups) };
  if (definition.description !== undefined) out.description = definition.description;
  if (definition.preferredSignature !== undefined) out.preferredSignature = definition.preferredSignature;
  if (definition.status !== undefined) out.status = definition.status;
  if (definition.aliases?.length) out.aliases = definition.aliases;
  if (definition.combinators !== undefined) out.combinators = definition.combinators;
  if (definition.generated !== undefined) out.generated = definition.generated;
  return out;
}

const SC_LISTS = [
  "SQL_KEYWORDS",
  "COMMON_SQL_KEYWORDS",
  "POSTGRES_SQL_KEYWORDS",
  "MYSQL_SQL_KEYWORDS",
  "MANTICORESEARCH_SQL_KEYWORDS",
  "SQLITE_SQL_KEYWORDS",
  "SQLSERVER_SQL_KEYWORDS",
  "ORACLE_SQL_TYPES",
  "HIGH_FREQUENCY_KEYWORDS",
  "DDL_ONLY_KEYWORDS",
  "WINDOW_FUNCTIONS",
  "SQL_FUNCTION_SIGNATURES",
  "POSTGRES_FUNCTION_SIGNATURES",
  "MYSQL_FUNCTION_SIGNATURES",
  "DUAL_ROLE_SQL_KEYWORDS",
  "SQLITE_FUNCTION_SIGNATURES",
  "SQLSERVER_FUNCTION_SIGNATURES",
  "SQLSERVER_DATEPART_FUNCTIONS",
  "SQLSERVER_DATEPART_VALUES",
  "MANTICORESEARCH_FUNCTION_SIGNATURES",
  "MYSQL_FUNCTION_APPLY_TEMPLATES",
  "COMMON_SQL_FUNCTION_NAMES",
  "SQL_ALIAS_RESERVED_WORDS",
  "JOIN_MODIFIER_KEYWORD_PHRASES",
];

export async function buildData() {
  const langSql = await import("@codemirror/lang-sql");
  const { CLICKHOUSE_FUNCTION_REGISTRY } = await importVue("lib/sql/clickhouse/functionRegistry.ts");
  const { CLICKHOUSE_AGGREGATE_FUNCTIONS } = await importVue("lib/sql/clickhouse/aggregateFunctions.ts");
  const { CLOUDFLARE_D1_COMMON_FUNCTION_NAMES } = await importVue("lib/sql/cloudflareD1.ts");
  const { DORIS_FUNCTION_DOCS, DORIS_FUNCTION_SIGNATURES } = await importVue("lib/sql/doris/functions.ts");
  const { pinyinFirstLetters, containsHan } = await importVue("lib/common/pinyin.ts");
  const sc = readFileSync(join(ROOT, "apps/desktop/src/lib/sql/sqlCompletion.ts"), "utf8");
  const sqlIdentifier = readFileSync(join(ROOT, "apps/desktop/src/lib/sql/sqlIdentifier.ts"), "utf8");

  // SC:551-574.
  const nonOracle = new Set(["BIGSERIAL", "BOOLEAN", "ELSEIF", "LIMIT", "LOCALTIME", "SERIAL", "STRING", "TEXT", "TIME", "USE"]);
  const oracleTypes = sourceLiteral(sc, "ORACLE_SQL_TYPES");
  const oracleKeywords = Array.from(
    new Set([
      ...words(true, langSql.PLSQL.spec.keywords).filter((keyword) => !nonOracle.has(keyword)),
      ...oracleTypes,
      "BULK COLLECT",
      "CONNECT BY",
      "DATABASE LINK",
      "EXECUTE IMMEDIATE",
      "FLASHBACK",
      "FOR UPDATE",
      "MATERIALIZED VIEW",
      "MERGE",
      "ORDER SIBLINGS BY",
      "OR REPLACE",
      "PACKAGE BODY",
      "PURGE",
      "RETURNING INTO",
      "SEQUENCE",
      "START WITH",
      "TYPE BODY",
    ]),
  );
  // SC:1250, SC:3584.
  const sqlKeywords = sourceLiteral(sc, "SQL_KEYWORDS");
  const aliasKeywordWords = [...new Set(words(false, sqlKeywords.join(" "), ...["StandardSQL", "MySQL", "MariaSQL", "PostgreSQL", "MSSQL", "SQLite", "PLSQL", "Cassandra"].map((name) => langSql[name].spec.keywords)))];
  const sqlserverIdentifierKeywords = [...new Set(words(true, langSql.MSSQL.spec.keywords).map((keyword) => keyword.toLowerCase()))];

  // pinyinFirstLetters per code point: "." is not Han, "*" is in `pinyinExceptions`.
  const pinyin = [];
  const pinyinExceptions = {};
  for (const [from, to] of [
    [0x2e80, 0x9fff],
    [0xf900, 0xfaff],
  ]) {
    let letters = "";
    for (let code = from; code <= to; code += 1) {
      const char = String.fromCodePoint(code);
      if (!containsHan(char)) {
        letters += ".";
        continue;
      }
      const first = pinyinFirstLetters(char);
      if (/^[a-z]$/.test(first)) letters += first;
      else {
        letters += "*";
        pinyinExceptions[code.toString(16)] = first;
      }
    }
    pinyin.push({ from, to, letters });
  }

  return {
    generatedBy: SCRIPT,
    clickhouse: {
      ordered: CLICKHOUSE_FUNCTION_REGISTRY.all().map(definitionView),
      aggregates: CLICKHOUSE_AGGREGATE_FUNCTIONS.map(definitionView),
    },
    oracleKeywords,
    aliasKeywordWords,
    sqlserverIdentifierKeywords,
    cloudflareD1CommonFunctionNames: [...CLOUDFLARE_D1_COMMON_FUNCTION_NAMES],
    dorisSignatures: [...DORIS_FUNCTION_SIGNATURES.entries()],
    dorisDocs: [...DORIS_FUNCTION_DOCS.entries()],
    pinyin,
    pinyinExceptions,
    sc: Object.fromEntries(SC_LISTS.map((name) => [name, list(sourceLiteral(sc, name))])),
    dataTypeKeywords: list(sourceLiteral(sc, "DATA_TYPE_KEYWORDS", { ORACLE_SQL_TYPES: oracleTypes })),
    postgresReservedIdentifierKeywords: list(sourceLiteral(sqlIdentifier, "POSTGRES_RESERVED_IDENTIFIER_KEYWORDS")),
    mysqlOnlyReservedIdentifierKeywords: list(sourceLiteral(sqlIdentifier, "MYSQL_ONLY_RESERVED_IDENTIFIER_KEYWORDS")),
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("sql-completion-data.mjs");
if (isMain) writeOrCheck(OUTPUT, await buildData(), SCRIPT);
