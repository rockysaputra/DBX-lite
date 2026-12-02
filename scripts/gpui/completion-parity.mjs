#!/usr/bin/env node
// Records Vue's SQL completion and editor-assistance behaviour as replayable cases for the GPUI
// ports (crates/dbx-gpui/tests/completion_parity.rs), plan P2.8 Tasks 6 and 7 (Ruling R6).
//
// Every output comes from the real Vue modules under tsx:
// - completion: lib/sql/sqlCompletion.ts driven the way QueryEditor.vue drives it
//   (QE:4789-4800: `sqlCompletionContextFromSemantic(buildSqlSemanticModel(..), getSqlCompletionContext(..))`
//   → `buildSqlCompletionItemsFromContext` → `prepareSqlCompletionReplacement`), over a stub schema,
//   with a real CodeMirror `EditorState` (lang-sql + createDbxCodeMirrorSqlDialect) as `editorState`;
// - auto-open and the trigger policy (QE `shouldTriggerSqlCompletionForPosition`, SFC source hashed);
// - history boost (`recordCompletionSelection` / `getHistoryBoost`, evaluated from the SC source);
// - SELECT * expansion, the grid condition editor (useDataGridConditionEditor + dataGridConditionHighlight),
//   batch column selection, tokens, identifier search, pinyin, presentation and insertion helpers;
// - Task 7: snippets and their per-database bodies, CodeMirror `snippet()` tab stops, INSERT value
//   hints, signature help, hover DDL, the semantic model, alias highlights, diagnostics, intentions.
// - `specCalls`: every call Vue's own specs make into these modules, with the real output
//   (scripts/gpui/spec-recorder.mjs).
//
// Offsets are JS string offsets (UTF-16 code units). Matrix SQL is ASCII, so they equal Rust byte
// offsets; a recorded spec call whose input holds non-ASCII text carries `nonAscii: true`.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/completion-parity.mjs [--check]
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { ROOT, SRC, evalSfcDeclaration, importVue, installLocalStorage, sfcDeclaration, sfcScript, sha256, srcUrl, writeOrCheck } from "./parity-harness.mjs";
import { groupSpecCalls, installSpecRecorder, runSpecs, toFixtureValue, writeOrCheckCompact } from "./spec-recorder.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/completion-parity.json");
const SCRIPT = "scripts/gpui/completion-parity.mjs";

// Modules whose spec calls are recorded, and the exported functions recorded.
const RECORDED = {
  "lib/sql/sqlCompletion.ts": ["buildSqlCompletionItems", "getSqlCompletionContext", "buildSqlCompletionItemsFromContext", "shouldAutoOpenSqlCompletion", "isSqlCompletionSuppressedContext", "isSqlStringLiteralContext", "isSqlCommentContext", "isSqlLikeCompletionStatement", "buildSnippetItemsForTest", "getSqlFunctionSignatureHelp", "buildSelectStarExpansion", "quoteSqlIdentifier", "getPostgresSequenceLiteralCompletionContext", "buildPostgresSequenceLiteralCompletionItems", "prepareSqlCompletionReplacement", "extractCteDefinitions", "shouldChainSqlCompletionAfterAccept", "getSqlCompletionResultValidFor"],
  "lib/sql/sqlCompletionTriggerPolicy.ts": ["shouldAllowSqlCompletionTrigger", "normalizeCompletionTriggerMode", "originForSqlCompletionProvider", "originForTypedSqlCompletionStart"],
  "lib/sql/sqlCompletionLookupTarget.ts": ["resolveSqlServerUseDatabaseCompletion"],
  "lib/editor/batchColumnSelection.ts": ["batchColumnSelectionColumnList", "shouldResolveSqlColumnCompletion", "batchColumnSelectionReplaceTo", "insertColumnIdentifierEnd", "batchColumnSelectionInsertReplacement", "isBatchColumnSelectionCompletionActive"],
  "lib/sql/identifierSearch.ts": ["identifierMatchScore", "matchesIdentifierSearch"],
  "lib/common/pinyin.ts": ["containsHan", "pinyinFirstLetters", "matchesPinyinInitials", "orderedSubsequenceSpan", "pinyinAwareMatchScore"],
  "lib/editor/sqlCompletionPresentation.ts": ["completionLabelPresentation", "compareSqlCompletions"],
  "lib/editor/sqlCompletionInsertion.ts": ["appendSqlCompletionSpace"],
  "lib/sql/semantic/tokens.ts": ["tokenizeSqlSemantic", "findActiveSqlStatementSpan", "isSuppressedSqlSemanticContext"],
  "lib/sql/semantic/dialect.ts": ["sqlSemanticDialectFor", "resolveSqlDialectId", "sqlReferenceAnalysisDialectFor"],
  "lib/sql/semantic/model.ts": ["buildSqlSemanticModel", "sqlSemanticTableNameSpans"],
  // lib/sql/semantic/completion.ts and references.ts take a built model as input; their behaviour
  // is covered through `items`, `selectStar` and `semanticModel` (the Rust port builds the model
  // from SQL), so their spec calls are not recorded.
  "lib/sql/semantic/aliasHighlights.ts": ["sqlAliasHighlightGroups"],
  "lib/sql/semantic/diagnostics.ts": ["buildSqlSemanticDiagnostics", "isSqlVirtualTableReference", "buildSqlParserErrorDiagnostic", "shouldRunSqlSemanticDiagnostics", "isSqlSemanticDiagnosticInputContext", "tableReferenceKey", "sqlSemanticDiagnosticRangesForViewport"],
  "lib/sql/sqlSnippetTemplates.ts": ["resolveSqlSnippetBodyForDatabase"],
  "lib/sql/insertValueHints.ts": ["parseInsertValueHints", "parseInsertValueHintsAtCursor", "parseInsertValuesClauses", "buildInsertValueHints", "expandToSqlStatementWindow", "insertValueHintsNeedTableColumns"],
  "lib/editor/hoverTableSql.ts": ["scopeHoverTables", "hoverTableMatchesScope", "sanitizeHoverDdl", "ddlForHoverPreview", "normalizeAlignedSqlWhitespace", "quoteIdentifier", "quoteQualifiedName", "buildHoverTableSql", "reformatHoverDdl"],
  "lib/editor/sqlHoverSearch.ts": ["findHoverSearchMatches"],
  "lib/editor/sqlHoverLayout.ts": ["sqlHoverScrollbarMetrics"],
  "lib/sql/sqlDiagnostics.ts": ["sqlErrorSqlMatchesEditor", "parseSqlErrorLocation", "lineColumnToOffset", "sqlErrorDecorationRange"],
  "lib/editor/sqlIntentionActions.ts": ["analyzeIntentionActions", "prepareExpandWildcardContext"],
  "lib/dataGrid/dataGridConditionCompletion.ts": ["dataGridFilterColumns", "dataGridConditionColumnOptions", "dataGridConditionIdentifierQuote"],
  "lib/dataGrid/dataGridConditionHighlight.ts": ["tokenizeDataGridCondition"],
};

// Vue specs that exercise those modules without vi.mock (the shim cannot hoist mocks).
const SPECS = [
  "lib/__tests__/sql/sqlCompletion.context.spec.ts",
  "lib/__tests__/sql/sqlCompletion.snippet.spec.ts",
  "lib/__tests__/sql/sqlCompletion.signature.spec.ts",
  "lib/__tests__/sql/sqlCompletion.pinyin.spec.ts",
  "lib/__tests__/sql/sqlCompletion.dolt.spec.ts",
  "lib/__tests__/sql/sqlCompletion.syntaxTree.spec.ts",
  "lib/__tests__/sql/sqlCompletionLookupTarget.spec.ts",
  "lib/__tests__/sql/semantic/completion.spec.ts",
  "lib/__tests__/sql/semantic/model.spec.ts",
  "lib/__tests__/sql/semantic/tokens.spec.ts",
  "lib/__tests__/sql/semantic/dialect.spec.ts",
  "lib/__tests__/sql/semantic/references.spec.ts",
  "lib/__tests__/sql/semantic/aliasHighlights.spec.ts",
  "lib/__tests__/sql/sqlIntentionActions.spec.ts",
  "lib/__tests__/editor/batchColumnSelection.spec.ts",
  "lib/__tests__/editor/sqlCompletionPresentation.spec.ts",
  "lib/__tests__/editor/sqlCompletionInsertion.spec.ts",
  "lib/__tests__/editor/sqlSignatureTooltip.spec.ts",
  "lib/__tests__/editor/sqlHoverLayout.spec.ts",
  "lib/editor/__tests__/hoverTableSql.spec.ts",
  "lib/editor/__tests__/sqlHoverSearch.spec.ts",
  "lib/__tests__/dataGrid/dataGridConditionCompletion.spec.ts",
  "lib/__tests__/dataGrid/dataGridConditionHighlight.spec.ts",
];

/** The 7 dialects the plan names, with the current schema QE passes as `currentSchema`. */
const DIALECTS = {
  postgres: { schema: "public", quote: '"' },
  mysql: { schema: undefined, quote: "`" },
  sqlserver: { schema: "dbo", quote: '"' },
  sqlite: { schema: undefined, quote: '"' },
  oracle: { schema: "APP", quote: '"' },
  clickhouse: { schema: "default", quote: "`" },
  duckdb: { schema: "main", quote: '"' },
};

// ---------------------------------------------------------------- stub schema
// 3 schemas, 20 tables (16 tables, 4 views), columns of every common type, routines, foreign keys.
const TABLES = [
  ["customers", "table", "", [["id", "integer", false, "Primary key"], ["name", "varchar(120)", false, "Customer name"], ["email", "varchar(255)", true], ["is_active", "boolean", false], ["created_at", "timestamp", false], ["balance", "decimal(12,2)", true]]],
  ["orders", "table", "", [["id", "bigint", false], ["customer_id", "integer", false], ["status", "varchar(20)", false, "open, paid or shipped"], ["total", "numeric(12,2)", false], ["created_at", "timestamp", false], ["note", "text", true]]],
  ["order_items", "table", "", [["id", "bigint", false], ["order_id", "bigint", false], ["product_id", "integer", false], ["quantity", "smallint", false], ["unit_price", "decimal(10,2)", false]]],
  ["products", "table", "", [["id", "integer", false], ["category_id", "integer", true], ["sku", "char(12)", false], ["name", "varchar(200)", false], ["price", "decimal(10,2)", false], ["attributes", "json", true]]],
  ["categories", "table", "", [["id", "integer", false], ["parent_id", "integer", true], ["name", "varchar(80)", false]]],
  ["suppliers", "table", "", [["id", "integer", false], ["name", "varchar(120)", false], ["country_code", "char(2)", true]]],
  ["employees", "table", "", [["id", "integer", false], ["department_id", "integer", true], ["first_name", "varchar(60)", false], ["last_name", "varchar(60)", false], ["hired_on", "date", false], ["salary", "float", true]]],
  ["departments", "table", "", [["id", "integer", false], ["name", "varchar(80)", false]]],
  ["payments", "table", "", [["id", "uuid", false], ["order_id", "bigint", false], ["amount", "decimal(12,2)", false], ["paid_at", "timestamptz", true], ["method", "enum('card','cash')", false]]],
  ["shipments", "table", "", [["id", "integer", false], ["order_id", "bigint", false], ["shipped_at", "datetime", true], ["tracking", "varchar(64)", true]]],
  ["inventory", "table", "", [["product_id", "integer", false], ["warehouse", "varchar(40)", false], ["on_hand", "int", false]]],
  ["audit_log", "table", "", [["id", "bigint", false], ["actor", "varchar(80)", true], ["payload", "jsonb", true], ["happened_at", "timestamp", false], ["raw", "blob", true]]],
  ["Order Details", "table", "", [["Order ID", "integer", false], ["Line No", "integer", false], ["Amount", "money", true]]],
  ["UserProfiles", "table", "", [["UserId", "integer", false], ["DisplayName", "nvarchar(100)", true], ["AvatarUrl", "varchar(500)", true]]],
  ["events", "table", "", [["id", "bigint", false], ["kind", "varchar(30)", false], ["at", "time", false], ["ip", "inet", true]]],
  ["active_customers", "view", "", [["id", "integer", false], ["name", "varchar(120)", false]]],
  ["order_summary", "view", "", [["order_id", "bigint", false], ["item_count", "bigint", false], ["total", "numeric", false]]],
  ["invoices", "table", "sales", [["id", "integer", false], ["order_id", "bigint", false], ["issued_on", "date", false], ["amount", "decimal(12,2)", false]]],
  ["invoice_lines", "table", "sales", [["invoice_id", "integer", false], ["line_no", "integer", false], ["description", "text", true]]],
  ["daily_totals", "view", "reporting", [["day", "date", false], ["orders", "bigint", false], ["revenue", "numeric", false]]],
];
const FOREIGN_KEYS = [
  ["orders", "fk_orders_customer", "customer_id", "customers", "id"],
  ["order_items", "fk_items_order", "order_id", "orders", "id"],
  ["order_items", "fk_items_product", "product_id", "products", "id"],
  ["products", "fk_products_category", "category_id", "categories", "id"],
  ["payments", "fk_payments_order", "order_id", "orders", "id"],
  ["employees", "fk_employees_department", "department_id", "departments", "id"],
];
const OBJECTS = [
  { name: "calc_tax", type: "function", signature: "calc_tax(amount numeric)", dataType: "numeric", comment: "Sales tax for an amount" },
  { name: "refresh_totals", type: "procedure", signature: "refresh_totals()" },
  { name: "order_seq", type: "sequence" },
  { name: "invoice_total", type: "function", signature: "invoice_total(invoice_id integer)", dataType: "numeric", schemaOverride: "sales" },
];

function schemaFor(db) {
  const { schema: current } = DIALECTS[db];
  const upper = db === "oracle";
  const id = (name) => (upper && /^[a-z_]+$/.test(name) ? name.toUpperCase() : name);
  const schemas = [current ?? (db === "mysql" ? "shop" : "main"), "sales", "reporting"].map(id);
  const schemaOf = (s) => (s ? id(s) : current);
  const tables = TABLES.map(([name, type, schema]) => ({ name: id(name), ...(schemaOf(schema) ? { schema: schemaOf(schema) } : {}), type, tableType: type === "view" ? "VIEW" : "BASE TABLE" }));
  const columnsByTable = {};
  for (const [name, , schema, columns] of TABLES) {
    const tableName = id(name);
    const s = schemaOf(schema);
    const cols = columns.map(([col, dataType, isNullable, comment]) => ({ name: id(col), table: tableName, ...(s ? { schema: s } : {}), dataType, isNullable, ...(comment ? { comment } : {}) }));
    if (s) columnsByTable[`${s}.${tableName}`] = cols;
    if (!schema) columnsByTable[tableName] = cols;
  }
  const foreignKeysByTable = {};
  for (const [table, fk, column, refTable, refColumn] of FOREIGN_KEYS) {
    (foreignKeysByTable[id(table)] ??= []).push({ name: id(fk), column: id(column), ref_schema: current ?? null, ref_table: id(refTable), ref_column: id(refColumn) });
  }
  const objects = OBJECTS.filter((o) => o.type !== "sequence" || db === "postgres" || db === "oracle").map(({ schemaOverride, ...o }) => ({ ...o, name: id(o.name), ...(schemaOf(schemaOverride) ? { schema: schemaOf(schemaOverride) } : {}) }));
  return { currentSchema: current ?? null, schemas, tables, objects, columnsByTable, foreignKeysByTable };
}

// --------------------------------------------------------------- SQL templates
// `|` marks the cursor; `Q` is replaced by the dialect's identifier quote. ASCII only, no `||`.
const TEMPLATES = [
  "|",
  "SEL|",
  "sel|",
  "SELECT |",
  "SELECT * FROM |",
  "SELECT * FROM cu|",
  "SELECT * FROM customers WHERE |",
  "SELECT * FROM customers WHERE na|",
  "SELECT * FROM customers c WHERE c.|",
  "SELECT c.| FROM customers c",
  "SELECT | FROM orders",
  "SELECT id, | FROM orders o JOIN customers c ON o.customer_id = c.id",
  "SELECT * FROM orders o JOIN |",
  "SELECT * FROM orders o JOIN customers c ON |",
  "SELECT * FROM orders o LEFT |",
  "SELECT * FROM sales.|",
  "SELECT * FROM sales.inv|",
  "SELECT * FROM reporting.daily_totals d WHERE d.|",
  "INSERT INTO |",
  "INSERT INTO orders (|",
  "INSERT INTO orders (id, |) VALUES (1, 2)",
  "INSERT INTO orders VALUES (|",
  "UPDATE |",
  "UPDATE orders SET |",
  "UPDATE orders SET status = 'x' WHERE |",
  "DELETE FROM |",
  "DELETE FROM orders WHERE |",
  "SELECT status, COUNT(*) FROM orders GROUP BY |",
  "SELECT status AS s, COUNT(*) AS n FROM orders GROUP BY s ORDER BY |",
  "SELECT * FROM orders ORDER BY |",
  "SELECT * FROM orders WHERE status = |",
  "SELECT * FROM orders WHERE total > 10 AND |",
  "SELECT * FROM orders WHERE customer_id IN (SELECT id FROM customers WHERE |)",
  "WITH recent AS (SELECT id, total FROM orders) SELECT | FROM recent",
  "WITH recent AS (SELECT id, total FROM orders) SELECT r.| FROM recent r",
  "SELECT * FROM (SELECT id, total FROM orders) t WHERE t.|",
  "SELECT coun|",
  "SELECT COUNT(|",
  "SELECT SUM(total) FROM orders WHERE |",
  "SELECT * FROM orders WHERE created_at > NOW|",
  "SELECT * FROM customers WHERE email LIKE '%|'",
  "-- comment |",
  "/* block | */",
  "SELECT * FROM orders; SELECT * FROM cust|",
  "SELECT * FROM orders o, customers c WHERE o.customer_id = c.|",
  "SELECT o.*, c.| FROM orders o JOIN customers c ON c.id = o.customer_id",
  "SELECT * FROM QOrder DetailsQ od WHERE od.|",
  "SELECT * FROM orders WHERE Q|",
  "SELECT * FROM orders o WHERE o.Q|Q",
  "CREATE TABLE t (id |",
  "ALTER TABLE |",
  "DROP TABLE |",
  "SELECT * FROM orders WHERE id = 1 |",
  "SELECT * FROM orders LIMIT |",
  "SELECT DISTINCT |",
  "SELECT * FROM customers WHERE zzq|",
  "SELECT * FROM user|",
  "SELECT * FROM orders o JOIN order_items oi ON |",
  "SELECT * FROM orders o INNER JOIN order_items oi USING (|",
  "SELECT calc|",
  "CALL |",
  "SELECT * FROM customers WHERE id = 1 GROUP BY |",
  "SELECT ord|er_id FROM order_items",
  "SELECT * FROM ORDERS WHERE STATUS |",
  "select * from orders where |",
  "SELECT oi.| FROM order_items AS oi",
  "SELECT * FROM customers WHERE c|",
  "SELECT * FROM orders o WHERE o.status = 'open' AND o.|",
  "SELECT * FROM cu| WHERE id = 1",
  "SELECT * FROM orders o JOIN customers c ON c.id = o.customer_id WHERE |",
];

const KEYWORD_CASES = ["upper", "preserve", "lower"];
/** Items kept per case, in Vue's order; `itemCount` gives the full length. */
const ITEM_CAP = 60;

function fill(template, db) {
  const text = template.replaceAll("Q", DIALECTS[db].quote);
  const cursor = text.indexOf("|");
  if (cursor < 0) throw new Error(`template without cursor: ${template}`);
  return { sql: text.slice(0, cursor) + text.slice(cursor + 1), cursor };
}

const toMap = (record) => new Map(Object.entries(record));

/** The fields of a completion item the port reproduces (`info` callbacks are UI only). */
function itemView(item) {
  const out = { label: item.label, type: item.type, boost: item.boost };
  for (const key of ["filterText", "detail", "apply", "replaceClosingQuote", "exactMatch", "dedupeKey", "batchSelectionMode", "batchSelectionQualifier", "insertAllColumns"]) if (item[key] !== undefined) out[key] = item[key];
  if (typeof item.info === "string") out.info = item.info;
  return out;
}

/** The context fields the port reads (QE and SC branch on these). */
function contextView(c) {
  const out = {};
  for (const key of ["prefix", "replacementRange", "qualifier", "qualifierParts", "contextKind", "statementKind", "suggestTables", "suggestColumns", "suggestKeywords", "suggestRoutines", "suggestJoinConditions", "exclusiveTableSuggestions", "exclusiveColumnSuggestions", "exclusiveRoutineSuggestions", "insertTable", "onStar", "dataTypeContext", "openingParenAfterCursor", "tableAliasAfterCursor", "isGroupBy"]) if (c[key] !== undefined) out[key] = c[key];
  out.referencedTables = c.referencedTables.map((t) => ({ name: t.name, ...(t.schema ? { schema: t.schema } : {}), ...(t.alias ? { alias: t.alias } : {}) }));
  return out;
}

export async function buildFixture() {
  installLocalStorage();
  installSpecRecorder(RECORDED);
  const langSql = await import("@codemirror/lang-sql");
  const { EditorState } = await import("@codemirror/state");
  const { ensureSyntaxTree, indentUnit } = await import("@codemirror/language");
  const autocomplete = await import("@codemirror/autocomplete");
  const SC = await importVue("lib/sql/sqlCompletion.ts");
  const { buildSqlSemanticModel, sqlSemanticTableNameSpans } = await importVue("lib/sql/semantic/model.ts");
  const semanticCompletion = await importVue("lib/sql/semantic/completion.ts");
  const policy = await importVue("lib/sql/sqlCompletionTriggerPolicy.ts");
  const { resolveSqlServerUseDatabaseCompletion } = await importVue("lib/sql/sqlCompletionLookupTarget.ts");
  const { createDbxCodeMirrorSqlDialect } = await importVue("lib/editor/codemirrorSqlDialect.ts");
  const { codeMirrorSqlDialect, codeMirrorSqlDialectForConnection } = await importVue("lib/database/jdbcDialect.ts");
  const batch = await importVue("lib/editor/batchColumnSelection.ts");
  const identifierSearch = await importVue("lib/sql/identifierSearch.ts");
  const pinyin = await importVue("lib/common/pinyin.ts");
  const presentation = await importVue("lib/editor/sqlCompletionPresentation.ts");
  const insertion = await importVue("lib/editor/sqlCompletionInsertion.ts");
  const tokens = await importVue("lib/sql/semantic/tokens.ts");
  const { resolveSqlStatementWindow } = await importVue("lib/sql/sqlSyntaxTreeWindow.ts");
  const snippetTemplates = await importVue("lib/sql/sqlSnippetTemplates.ts");
  const { DATABASE_TYPES } = await importVue("types/generated/databaseTypes.ts");
  const insertHints = await importVue("lib/sql/insertValueHints.ts");
  const hover = await importVue("lib/editor/hoverTableSql.ts");
  const hoverSearch = await importVue("lib/editor/sqlHoverSearch.ts");
  const { sqlAliasHighlightGroups } = await importVue("lib/sql/semantic/aliasHighlights.ts");
  const semanticDiagnostics = await importVue("lib/sql/semantic/diagnostics.ts");
  const sqlDiagnostics = await importVue("lib/sql/sqlDiagnostics.ts");
  const mysqlRoutine = await importVue("lib/sql/mysqlRoutineSyntaxDiagnostics.ts");
  const oracleSyntax = await importVue("lib/sql/oracleSyntaxDiagnostics.ts");
  const intentions = await importVue("lib/editor/sqlIntentionActions.ts");
  const { SQL_SEMANTIC_BASELINE_FIXTURES, sqlFixtureCursor } = await importVue("lib/sql/semantic/fixtures.ts");
  const conditionEditor = await importVue("composables/useDataGridConditionEditor.ts");
  const { tokenizeDataGridCondition } = await importVue("lib/dataGrid/dataGridConditionHighlight.ts");
  const conditionCompletion = await importVue("lib/dataGrid/dataGridConditionCompletion.ts");
  const { default: en } = await importVue("i18n/locales/en.ts");
  const { ref, nextTick } = await import("vue");

  // QE:382 completionTranslations, with QE:306 SQL_FUNCTION_NAMES read from the SFC.
  const qe = sfcScript("components/editor/QueryEditor.vue");
  const fnNamesSource = sfcDeclaration(qe, "SQL_FUNCTION_NAMES", "QueryEditor.vue");
  const SQL_FUNCTION_NAMES = evalSfcDeclaration(fnNamesSource, "SQL_FUNCTION_NAMES", {}, "QueryEditor.vue");
  const c = en.editor.completion;
  const translations = {
    nullValue: c.nullValue,
    isNull: c.isNull,
    isNotNull: c.isNotNull,
    stringLiteral: c.stringLiteral,
    numericLiteral: c.numericLiteral,
    booleanValue: c.booleanValue,
    starExpansionColumns: c.starExpansionColumns,
    tableAlias: c.tableAlias,
    functionDescriptions: Object.fromEntries(SQL_FUNCTION_NAMES.map((name) => [name, c.functionDescriptions[name] ?? `editor.completion.functionDescriptions.${name}`])),
  };

  const behaviorDialect = (db) => {
    const syntax = codeMirrorSqlDialectForConnection({ db_type: db });
    const dialect = codeMirrorSqlDialect(db);
    return { dialect, syntaxDialect: syntax, behavior: syntax === "clickhouse" ? dialect : (syntax ?? dialect) };
  };
  const editorStateFor = (sql, cursor, db) => {
    const { syntaxDialect } = behaviorDialect(db);
    const state = EditorState.create({ doc: sql, selection: { anchor: cursor }, extensions: [langSql.sql({ dialect: createDbxCodeMirrorSqlDialect(langSql, syntaxDialect, db) })] });
    ensureSyntaxTree(state, sql.length, 5000);
    return state;
  };
  const schemas = Object.fromEntries(Object.keys(DIALECTS).map((db) => [db, schemaFor(db)]));
  const providerInput = (db, settings) => {
    const s = schemas[db];
    const { dialect } = behaviorDialect(db);
    return {
      tables: s.tables,
      objects: s.objects,
      columnsByTable: toMap(s.columnsByTable),
      foreignKeysByTable: toMap(s.foreignKeysByTable),
      schemas: s.schemas,
      translations,
      snippets: settings.snippets === "default" ? undefined : [],
      dialect,
      databaseType: db,
      currentSchema: s.currentSchema ?? undefined,
      keywordCase: settings.keywordCase,
      functionCase: settings.functionCase,
      autoAliasTables: settings.autoAliasTables,
    };
  };
  /** QE:4789-4800 + QE:4360 for one position. */
  const completeAt = (sqlModule, sql, cursor, db, settings) => {
    const state = editorStateFor(sql, cursor, db);
    const opts = { databaseType: db, dialect: behaviorDialect(db).behavior, editorState: state };
    if (sqlModule.isSqlCompletionSuppressedContext(sql, cursor, { databaseType: db, editorState: state })) return { suppressed: true, from: cursor, items: [] };
    const legacy = sqlModule.getSqlCompletionContext(sql, cursor, opts);
    const context = semanticCompletion.sqlCompletionContextFromSemantic(buildSqlSemanticModel(sql, cursor, opts), legacy);
    const items = sqlModule.buildSqlCompletionItemsFromContext(context, providerInput(db, settings));
    const replacement = sqlModule.prepareSqlCompletionReplacement(sql, cursor, context, items);
    return { suppressed: false, context, from: replacement.from, items: replacement.items };
  };

  // ------------------------------------------------------------ Task 6: items
  const items = [];
  TEMPLATES.forEach((template, index) => {
    for (const db of Object.keys(DIALECTS)) {
      const variants = [{ snippets: [] }];
      if (index % 5 === 0) variants.push({ snippets: "default" });
      for (const variant of variants) {
        const settings = { keywordCase: KEYWORD_CASES[index % 3], functionCase: KEYWORD_CASES[(index + 1) % 3], autoAliasTables: index % 2 === 0, snippets: variant.snippets };
        const { sql, cursor } = fill(template, db);
        const name = `${db} #${index} ${template}${variant.snippets === "default" ? " (default snippets)" : ""}`;
        try {
          const r = completeAt(SC, sql, cursor, db, settings);
          items.push({ name, dbType: db, dialect: behaviorDialect(db).behavior, sql, cursor, settings, suppressed: r.suppressed, ...(r.context ? { context: contextView(r.context) } : {}), from: r.from, itemCount: r.items.length, items: r.items.slice(0, ITEM_CAP).map(itemView) });
        } catch (error) {
          items.push({ name, dbType: db, sql, cursor, settings, error: String(error.message) });
        }
      }
    }
  });

  // ------------------------------------------------- auto-open and trigger policy
  // QE `shouldTriggerSqlCompletionForPosition` (QE:5001), with the facts computed from lib calls.
  const triggerFnSource = sfcDeclaration(qe, "shouldTriggerSqlCompletionForPosition", "QueryEditor.vue");
  const AUTO_EXTRA = ["SELECT * FROM orders o WHERE o.|", "SELECT a,|", "SELECT f(|", "SELECT * FROM orders;|", "SELECT * FROM t WHERE x = (|", "SELECT [|", "SELECT * FROM orders ON |", "SELECT * FROM a LEFT JOIN |", "CALL app.|", "SELECT nextval('ord|", "SELECT nextval('public.|", "USE |", "USE ma|", "SELECT 1 |", "SELECT $|", "SELECT @|", "SELECT * FROM t WHERE a IN (|", "SELECT * FROM t WHERE a BETWEEN |", "SELECT * FROM t WHERE a IS |", "SELECT * FROM t WHERE NOT |", "SELECT * FROM t WHERE a LIKE |", "INSERT INTO t VALUES (|", "SELECT 'a|b'", "SELECT \"a|", "SELECT 1 -- x|", "SELECT 1 # x|", "SELECT 1; /* x|"];
  const autoOpen = [];
  const autoInputs = [...TEMPLATES, ...AUTO_EXTRA];
  autoInputs.forEach((template, index) => {
    for (const db of Object.keys(DIALECTS)) {
      const { sql, cursor } = fill(template, db);
      const state = editorStateFor(sql, cursor, db);
      const opts = { databaseType: db, dialect: behaviorDialect(db).behavior, editorState: state };
      const lexical = { databaseType: db, editorState: state };
      const sequence = SC.getPostgresSequenceLiteralCompletionContext(sql, cursor, db);
      const suppressed = SC.isSqlCompletionSuppressedContext(sql, cursor, lexical);
      const useDatabase = resolveSqlServerUseDatabaseCompletion({ sql, cursor, databaseType: db });
      const ctx = sequence ?? SC.getSqlCompletionContext(sql, cursor, opts);
      const prevChar = sql[cursor - 1] ?? "";
      const positionalEligible = SC.shouldAutoOpenSqlCompletion(sql, cursor, opts);
      const facts = {
        hasIdentifierPrefix: ctx.prefix.length > 0,
        qualifierTriggered: prevChar === "." && ("from" in ctx ? ctx.schema != null : ctx.qualifier != null),
        useDatabasePrefix: useDatabase?.prefix ?? null,
        positionalEligible,
      };
      const trigger = {};
      for (const mode of policy.SQL_COMPLETION_TRIGGER_MODES) {
        trigger[mode] = suppressed && !sequence ? false : mode === "manual" ? false : policy.shouldAllowSqlCompletionTrigger(mode, { origin: "typing", ...facts, ...(mode === "positional" ? {} : { positionalEligible: undefined }) });
      }
      autoOpen.push({
        name: `${db} #${index} ${template}`,
        dbType: db,
        sql,
        cursor,
        suppressed,
        stringLiteral: SC.isSqlStringLiteralContext(sql, cursor, lexical),
        comment: SC.isSqlCommentContext(sql, cursor, lexical),
        sequenceLiteral: sequence,
        useDatabase: useDatabase ?? null,
        shouldAutoOpen: positionalEligible,
        facts,
        trigger,
        explicitAllowed: !(suppressed && !sequence),
      });
    }
  });

  const triggerPolicy = [];
  for (const mode of ["manual", "require-prefix", "positional"]) {
    for (const origin of ["typing", "explicit"]) {
      for (const hasIdentifierPrefix of [false, true]) for (const qualifierTriggered of [false, true]) for (const useDatabasePrefix of [null, "", "m"]) for (const positionalEligible of [undefined, false, true]) {
        const facts = { origin, hasIdentifierPrefix, qualifierTriggered, useDatabasePrefix, ...(positionalEligible === undefined ? {} : { positionalEligible }) };
        triggerPolicy.push({ mode, facts, allow: policy.shouldAllowSqlCompletionTrigger(mode, facts) });
      }
    }
  }
  const normalizeTriggerMode = ["manual", "require-prefix", "positional", "Manual", "", null, 3, "always"].map((value) => ({ value, mode: policy.normalizeCompletionTriggerMode(value) }));
  const origins = [];
  for (const active of [null, "typing", "explicit"]) {
    origins.push({ fn: "originForTypedSqlCompletionStart", active, explicit: null, origin: policy.originForTypedSqlCompletionStart(active) });
    for (const explicit of [false, true]) origins.push({ fn: "originForSqlCompletionProvider", active, explicit, origin: policy.originForSqlCompletionProvider(active, explicit) });
  }

  // ------------------------------------------------------------ history boost
  // `recordCompletionSelection` (SC:5403) and the private `getHistoryBoost` (SC:5415), compiled from
  // the SC source so the boost per entry is observable; plus full item orderings on a fresh module.
  const scSource = readFileSync(join(SRC, "lib/sql/sqlCompletion.ts"), "utf8");
  const scPlain = scSource.replace(/^export /gm, "");
  const historyDecls = ["COMPLETION_STATS_MAX_ENTRIES", "completionStats", "recordCompletionSelection", "getHistoryBoost"].map((n) => sfcDeclaration(scPlain, n, "sqlCompletion.ts"));
  // One fresh closure per sequence, so the stats start empty.
  const historySequence = (accepts, queries) => {
    const body = historyDecls.join("\n");
    const api = evalSfcDeclaration(`${body}\nconst __api = { recordCompletionSelection, getHistoryBoost, size: () => completionStats.size };`, "__api", {}, "sqlCompletion.ts");
    for (const [label, type] of accepts) api.recordCompletionSelection(label, type);
    return { boosts: queries.map(([label, type]) => ({ label, type, boost: api.getHistoryBoost(label, type) })), size: api.size() };
  };
  const historyBoost = [];
  historyBoost.push({ name: "single accept", accepts: [["orders", "table"]], ...historySequence([["orders", "table"]], [["orders", "table"], ["orders", "column"], ["customers", "table"]]) });
  const many = Array.from({ length: 8 }, () => ["status", "column"]);
  historyBoost.push({ name: "count capped at 500", accepts: many, ...historySequence(many, [["status", "column"]]) });
  const steps = [];
  for (let n = 1; n <= 7; n++) steps.push({ name: `${n} accepts`, accepts: Array.from({ length: n }, () => ["SELECT", "keyword"]), ...historySequence(Array.from({ length: n }, () => ["SELECT", "keyword"]), [["SELECT", "keyword"]]) });
  historyBoost.push(...steps);
  const lru = [["first", "table"], ...Array.from({ length: 512 }, (_, i) => [`t${i}`, "table"])];
  historyBoost.push({ name: "LRU evicts the oldest past 512", accepts: lru, ...historySequence(lru, [["first", "table"], ["t0", "table"], ["t511", "table"]]) });
  const touched = [["first", "table"], ...Array.from({ length: 511 }, (_, i) => [`t${i}`, "table"]), ["first", "table"], ["t511", "table"]];
  historyBoost.push({ name: "re-accept moves an entry to the newest slot", accepts: touched, ...historySequence(touched, [["first", "table"], ["t0", "table"], ["t1", "table"]]) });

  // Full orderings with history, each on a fresh sqlCompletion.ts instance (module-level stats).
  const historyOrder = [];
  const HISTORY_CASES = [
    ["SELECT * FROM |", "postgres", [["products", "table"], ["products", "table"]]],
    ["SELECT * FROM o|", "mysql", [["order_items", "table"]]],
    ["SELECT | FROM orders", "postgres", [["total", "column"], ["total", "column"], ["total", "column"]]],
    ["SELECT * FROM orders WHERE |", "sqlserver", [["status", "column"]]],
    ["SEL|", "sqlite", [["SELECT", "keyword"]]],
    ["SELECT co|", "duckdb", [["COALESCE", "function"], ["COALESCE", "function"]]],
    ["SELECT * FROM cu|", "oracle", [["CUSTOMERS", "table"]]],
    ["SELECT * FROM |", "clickhouse", Array.from({ length: 7 }, () => ["suppliers", "table"])],
  ];
  for (const [index, [template, db, accepts]] of HISTORY_CASES.entries()) {
    const fresh = await import(`${srcUrl("lib/sql/sqlCompletion.ts")}?history=${index}`);
    for (const [label, type] of accepts) fresh.recordCompletionSelection(label, type);
    const settings = { keywordCase: "upper", functionCase: "upper", autoAliasTables: false, snippets: [] };
    const { sql, cursor } = fill(template, db);
    const r = completeAt(fresh, sql, cursor, db, settings);
    historyOrder.push({ name: `${db} ${template}`, dbType: db, sql, cursor, settings, accepts, from: r.from, itemCount: r.items.length, items: r.items.slice(0, ITEM_CAP).map(itemView) });
  }

  // ------------------------------------------------------------ SELECT * expansion
  // QE:1193 `selectStarExpansionTargetForView` then QE:2887 `buildSelectStarExpansion(target.context,
  // columnsByReference, props.dialect, target.qualifierSql, props.databaseType)`.
  const STAR_CASES = ["SELECT * FROM orders", "SELECT * FROM orders o", "SELECT o.* FROM orders o", "SELECT * FROM orders o JOIN customers c ON c.id = o.customer_id", "SELECT c.* FROM orders o JOIN customers c ON c.id = o.customer_id", "SELECT * FROM sales.invoices", "SELECT * FROM QOrder DetailsQ", "SELECT * FROM UserProfiles up", "SELECT id, * FROM categories", "SELECT * FROM orders WHERE id = 1", "SELECT count(*) FROM orders", "SELECT * FROM missing_table", "WITH r AS (SELECT id FROM orders) SELECT * FROM r", "SELECT * FROM (SELECT id FROM orders) t"];
  const selectStar = [];
  for (const template of STAR_CASES) {
    for (const db of Object.keys(DIALECTS)) {
      const sql = template.replaceAll("Q", DIALECTS[db].quote);
      const star = sql.indexOf("*", sql.indexOf("SELECT") + 6);
      const cursor = star + 1;
      const state = editorStateFor(sql, cursor, db);
      const opts = { databaseType: db, dialect: behaviorDialect(db).behavior, editorState: state };
      const model = buildSqlSemanticModel(sql, cursor, opts);
      const intent = model.cursorIntent;
      const caseOut = { name: `${db} ${template}`, dbType: db, sql, cursor: star, applyDialect: behaviorDialect(db).dialect };
      const eligible = intent.kind === "star" && intent.confidence === "high" && sql.slice(intent.replacementRange.start, intent.replacementRange.end) === "*";
      const sources = eligible ? semanticCompletion.sqlSemanticSelectStarTableSources(model) : [];
      if (!eligible || sources.length === 0) {
        selectStar.push({ ...caseOut, target: null, expansion: null });
        continue;
      }
      const references = sources.map((source) => {
        const parts = source.qualifiedName?.parts ?? [];
        return { name: source.metadataTarget?.table ?? source.name, nameQuoted: !!parts[parts.length - 1]?.quote, database: source.metadataTarget?.database, schema: source.metadataTarget?.schema ?? source.qualifierParts[source.qualifierParts.length - 1], schemaQuoted: source.qualifierParts.length > 0 ? !!parts[parts.length - 2]?.quote : undefined, alias: source.alias, aliasSql: source.aliasSpan ? sql.slice(source.aliasSpan.start, source.aliasSpan.end) : source.alias };
      });
      const context = semanticCompletion.sqlCompletionContextFromSemantic(model, SC.getSqlCompletionContext(sql, cursor, opts));
      if (context.statementKind !== "select" || !context.onStar) {
        selectStar.push({ ...caseOut, target: null, expansion: null });
        continue;
      }
      const s = schemas[db];
      const columnsByReference = new Map();
      for (const ref of references) {
        const schema = ref.schema ?? s.currentSchema ?? undefined;
        const key = schema ? `${schema}.${ref.name}` : ref.name;
        const columns = s.columnsByTable[key] ?? s.columnsByTable[ref.name] ?? [];
        if (columns.length) columnsByReference.set(key, columns);
      }
      const qualifierSql = semanticCompletion.sqlSemanticSelectStarQualifierSql(model);
      const expansion = columnsByReference.size === references.length ? SC.buildSelectStarExpansion({ ...context, referencedTables: references }, columnsByReference, behaviorDialect(db).dialect, qualifierSql, db) : null;
      selectStar.push({ ...caseOut, target: { from: intent.replacementRange.start, to: intent.replacementRange.end, references: references.map((r) => JSON.parse(JSON.stringify(r))), qualifierSql: qualifierSql ?? null, columnKeys: [...columnsByReference.keys()] }, expansion });
    }
  }

  // ------------------------------------------------------------ grid condition editor
  // components/grid/DataGridConditionEditor.vue → composables/useDataGridConditionEditor.ts (P2.6 R5).
  const CONDITION_COLUMNS = [{ name: "id" }, { name: "customer_id", comment: "Owner" }, { name: "status" }, { name: "created_at" }, { name: "Order Total", insertText: '"Order Total"' }, { name: "statusCode" }, "note"];
  const CONDITION_INPUTS = {
    where: ["s|", "st|", "id = 1 |", "id = 1 a|", "id = 1 AND |", "id = 1 AND cu|", "status = 'o|'", "status IS |", "status IN (|", "created_at > now() o|", "|", "c|", "zz|", "sC|", "id|", "ID|", '"Ord|', "(st|", "id = 1 OR s| = 2", "note LIKE |"],
    orderBy: ["|", "s|", "created_at DESC, |", "created_at DESC, st|", "id|", "c| ASC", "(st|", "zz|", '"Ord|'],
  };
  const condition = [];
  for (const [kindKey, inputs] of Object.entries(CONDITION_INPUTS)) {
    const kind = kindKey === "where" ? "where" : "orderBy";
    for (const input of inputs) {
      for (const identifierQuote of [undefined, '"', "`"]) {
        const cursor = input.indexOf("|");
        const value = input.slice(0, cursor) + input.slice(cursor + 1);
        const v = ref(""),
          s = ref(0),
          e = ref(0);
        const editor = conditionEditor.useDataGridConditionEditor({ kind, value: v, selectionStart: s, selectionEnd: e, identifierQuote, columns: CONDITION_COLUMNS, historyScope: { connectionId: "c1", database: "db", table: "orders" }, suggestionDebounceMs: 0 });
        v.value = value;
        s.value = cursor;
        e.value = cursor;
        await nextTick();
        await new Promise((r) => setTimeout(r, 0));
        await new Promise((r) => setTimeout(r, 0));
        const suggestions = editor.suggestions.value.map((x) => ({ ...x }));
        const replacementRange = editor.replacementRange.value ? { ...editor.replacementRange.value } : null;
        const highlightedIndex = editor.highlightedIndex.value;
        const accepted = suggestions.length && suggestions[0].kind !== "history" ? editor.accept(0) : false;
        condition.push({ name: `${kind} ${input} quote=${identifierQuote ?? "none"}`, kind, value, cursor, identifierQuote: identifierQuote ?? null, columns: CONDITION_COLUMNS, suggestions, replacementRange, highlightedIndex, accepted, acceptedValue: accepted ? v.value : null, acceptedCaret: accepted ? s.value : null });
        editor.dismiss();
      }
    }
  }
  const conditionHighlight = ["id = 1 AND status = 'open'", "created_at >= '2026-01-01' OR note IS NOT NULL", '"Order Total" > 10.5', "`id` IN (1, 2, 3)", "name LIKE 'a%' ESCAPE '\\\\'", "status = 'it''s'", "a.b = c", "x BETWEEN 1 AND 2", "CASE WHEN a THEN b ELSE c END", "id DESC, name ASC", "-1.5e3 < value", "", "  ", "true AND false", "isnull(x)", "unterminated 'abc"].map((text) => ({ text, tokens: tokenizeDataGridCondition(text) }));
  const conditionQuote = [];
  for (const [value, start, end] of [["", 0, 0], ["abc", 3, 3], ["abc", 0, 3], ["a = ", 4, 4], ["'x", 2, 2], ["x'", 1, 1], ["a 'b' c", 3, 4]]) {
    for (const quote of ["'", '"']) conditionQuote.push({ value, selectionStart: start, selectionEnd: end, quote, result: conditionEditor.completeDataGridConditionQuote(value, start, end, quote) });
  }
  const conditionColumns = [];
  for (const db of [undefined, "postgres", "mysql", "sqlserver", "oracle", "clickhouse"]) {
    conditionColumns.push({ dbType: db ?? null, input: CONDITION_COLUMNS, options: conditionCompletion.dataGridConditionColumnOptions(CONDITION_COLUMNS, db), identifierQuote: conditionCompletion.dataGridConditionIdentifierQuote(db) ?? null, identifierQuoteRuntime: conditionCompletion.dataGridConditionIdentifierQuote(db, "`") ?? null });
  }

  // ------------------------------------------------------------ batch column selection
  const batchColumnSelection = { columnList: [], shouldResolve: [], replaceTo: [], identifierEnd: [], insertReplacement: [], active: [] };
  for (const candidates of [["id"], ["id", "name"], ["a", "b", "c"]]) for (const mode of ["select", "insert"]) for (const qualifier of [undefined, "o", '"o"']) batchColumnSelection.columnList.push({ candidates, mode, qualifier: qualifier ?? null, list: batch.batchColumnSelectionColumnList(candidates, mode, qualifier) });
  for (const suggestColumns of [false, true]) for (const hasReferencedTables of [false, true]) for (const prefix of ["", "na"]) for (const typedActivation of [false, true]) for (const selectListColumnContext of [false, true]) {
    const o = { suggestColumns, hasReferencedTables, prefix, typedActivation, selectListColumnContext };
    batchColumnSelection.shouldResolve.push({ ...o, resolve: batch.shouldResolveSqlColumnCompletion(o) });
  }
  for (const mode of ["select", "insert"]) for (const nextCharacter of ["", ")", " ", ",", "x", '"', "`"]) for (const replaceClosingQuote of [undefined, '"', "`"]) batchColumnSelection.replaceTo.push({ to: 10, mode, nextCharacter, replaceClosingQuote: replaceClosingQuote ?? null, result: batch.batchColumnSelectionReplaceTo({ to: 10, mode, nextCharacter, replaceClosingQuote }) });
  for (const [text, from, to] of [["name", 0, 2], ["name)", 0, 2], ['"na me"', 0, 3], ["`a b`,", 0, 2], ["[x y] ", 0, 2], ["abc def", 0, 1], ["", 0, 0], ["a.b", 0, 1], ['"unterminated', 0, 4]]) batchColumnSelection.identifierEnd.push({ text, from, to, end: batch.insertColumnIdentifierEnd(text, from, to) });
  for (const [document, from, to, columns, valuesKeyword, valueCount] of [["INSERT INTO t ()", 15, 15, "a, b", "VALUES", 2], ["INSERT INTO t (", 15, 15, "a, b", "VALUES", 2], ["INSERT INTO t () VALUES (1)", 15, 15, "a", "VALUES", 1], ["insert into t (x", 15, 16, "a, b, c", "values", 3], ["INSERT INTO t (a) SELECT 1", 15, 16, "a, b", "VALUES", 2]]) batchColumnSelection.insertReplacement.push({ document, from, to, columns, valuesKeyword, valueCount, result: batch.batchColumnSelectionInsertReplacement({ document, from, to, columns, valuesKeyword, valueCount }) });
  for (const status of ["active", "pending", null]) batchColumnSelection.active.push({ status, active: batch.isBatchColumnSelectionCompletionActive(status) });

  // ------------------------------------------------------------ small helpers
  const IDENT_CANDIDATES = ["order_items", "OrderItems", "orders", "customer_id", "createdAt", "ID", "user_profile_id", "x", "订单", "订单明细", "客户名称"];
  const IDENT_QUERIES = ["o", "oi", "ord", "items", "OI", "ci", "cid", "ca", "id", "upi", "zz", "", "dd", "dingdan", "ddmx", "kh", "订", "明细"];
  const identifierSearchCases = [];
  const pinyinCases = [];
  for (const candidate of IDENT_CANDIDATES) {
    pinyinCases.push({ text: candidate, containsHan: pinyin.containsHan(candidate), firstLetters: pinyin.pinyinFirstLetters(candidate) });
    for (const query of IDENT_QUERIES) {
      identifierSearchCases.push({ candidate, query, score: identifierSearch.identifierMatchScore(candidate, query), matches: identifierSearch.matchesIdentifierSearch(candidate, query) });
      pinyinCases.push({ candidate, query, matchesInitials: pinyin.matchesPinyinInitials(candidate, query), span: pinyin.orderedSubsequenceSpan(candidate, query), score: pinyin.pinyinAwareMatchScore(candidate, query) });
    }
  }
  const presentationCases = [];
  for (const [label, filterText] of [["orders", undefined], ["orders", "ord"], ["order_items", "oi"], ["select *", "sel"], ["SELECT *", "ssf"], ["x", " "], ["订单", "dd"]]) presentationCases.push({ label, filterText: filterText ?? null, presentation: presentation.completionLabelPresentation(label, filterText) });
  const SORT_ITEMS = [{ label: "zeta", type: "column" }, { label: "alpha", type: "column" }, { label: "Beta", type: "table" }, { label: "beta", type: "keyword" }, { label: "oi order_items", sortText: "order_items", type: "table" }, { label: "Gamma", type: "column" }];
  const sortCases = [false, true].map((sortColumnsAlphabetically) => ({ sortColumnsAlphabetically, input: SORT_ITEMS, sorted: [...SORT_ITEMS].sort((a, b) => presentation.compareSqlCompletions(a, b, sortColumnsAlphabetically)).map((i) => i.label) }));
  const insertionCases = [];
  for (const itemType of ["keyword", "table", "column", "snippet", "function", "schema", "variable", "property", "text"]) for (const insertText of ["orders", "orders ", "public.", ""]) for (const nextCharacter of [undefined, "", " ", ",", ")", "x", "'"]) for (const enabled of [true, false]) insertionCases.push({ insertText, itemType, nextCharacter: nextCharacter ?? null, enabled, result: insertion.appendSqlCompletionSpace(insertText, { enabled, itemType, nextCharacter }) });
  const chainCases = [{ type: "schema", apply: "public." }, { type: "schema", apply: "public" }, { type: "table", apply: "orders." }, { type: "schema" }, {}].map((item) => ({ item, chain: SC.shouldChainSqlCompletionAfterAccept(item) }));
  const quoteCases = [];
  for (const identifier of ["orders", "Orders", "order items", "select", "a`b", 'a"b', "a]b", "123abc", "_x", "ORDERS", "名前"]) for (const dialect of [undefined, "mysql", "postgres", "sqlserver", "oracle", "upper"]) quoteCases.push({ identifier, dialect: dialect ?? null, quoted: SC.quoteSqlIdentifier(identifier, dialect) });
  const cteCases = ["WITH a AS (SELECT 1) SELECT * FROM a", "WITH a(x, y) AS (SELECT 1, 2), b AS (SELECT x FROM a) SELECT * FROM b", "WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t) SELECT n FROM t", "SELECT 1", "WITH x AS (SELECT id, name AS label FROM users) SELECT * FROM x"].map((sql) => ({ sql, ctes: SC.extractCteDefinitions(sql) }));
  const validForCases = ["SELECT ord", "SELECT o.", "SELECT ", "SELECT \"Or", "SELECT `a b", "SELECT 订"].map((sql) => {
    const r = SC.getSqlCompletionResultValidFor(sql, sql.length);
    return { sql, cursor: sql.length, validFor: r ? { source: r.source, flags: r.flags } : null };
  });

  // tokens and statement window
  const TOKEN_SQL = ["SELECT a, b FROM t WHERE x = 'it''s' -- note\n;", "SELECT $$body; text$$, $tag$x$tag$ FROM t", "SELECT `a b`, \"c\", [d] FROM t", "SELECT 1.5e3, -2, 0x1F, :name, ?, @v, $1 FROM t", "/* c1 */ SELECT /* c2 */ 1; SELECT 2", "SELECT 'unterminated", "SELECT a FROM t # mysql comment\nWHERE 1", "SELECT \"x\"\"y\" FROM t", "SELECT 'a\\'b' FROM t", "SELECT (1 + (2 * 3)) FROM t"];
  const tokenCases = [];
  for (const sql of TOKEN_SQL) for (const dialectId of ["mysql", "postgres", "sqlserver", "sqlite", "oracle", "clickhouse", "duckdb"]) {
    const toks = tokens.tokenizeSqlSemantic(sql, dialectId);
    const spans = [0, Math.floor(sql.length / 2), sql.length].map((cursor) => ({ cursor, span: tokens.findActiveSqlStatementSpan(sql, toks, cursor), suppressed: tokens.isSuppressedSqlSemanticContext(toks, cursor) }));
    tokenCases.push({ sql, dialectId, tokens: toks, statements: spans });
  }
  const statementWindow = [];
  for (const [sql, cursors] of [["SELECT 1; SELECT 2; SELECT 3", [0, 9, 10, 20, 28]], ["SELECT ';'; SELECT 2", [5, 12]], ["CREATE FUNCTION f() RETURNS int AS $$ BEGIN; RETURN 1; END $$; SELECT 1", [40, 66]], ["SELECT 1\n\nSELECT 2", [3, 12]]]) {
    for (const cursor of cursors) for (const db of ["postgres", "mysql"]) {
      const dialectId = db;
      statementWindow.push({ sql, cursor, dbType: db, withoutState: resolveSqlStatementWindow(sql, cursor, undefined, dialectId), withState: resolveSqlStatementWindow(sql, cursor, editorStateFor(sql, cursor, db), dialectId) });
    }
  }
  const tableNameSpans = ["SELECT * FROM a JOIN b.c ON 1=1", "UPDATE t SET x = 1", "INSERT INTO s.t (a) VALUES (1)", "DELETE FROM \"Q t\" WHERE 1"].map((sql) => ({ sql, spans: sqlSemanticTableNameSpans(sql, { databaseType: "postgres" }) }));

  // ------------------------------------------------------------ Task 7: snippets
  const snippetDbs = [...DATABASE_TYPES, null];
  const allSnippets = [...snippetTemplates.DEFAULT_SQL_SNIPPETS, ...snippetTemplates.MANTICORESEARCH_SQL_SNIPPETS];
  const snippetBodies = [];
  for (const snippet of allSnippets) for (const db of snippetDbs) snippetBodies.push({ id: snippet.id, dbType: db, body: snippetTemplates.resolveSqlSnippetBodyForDatabase(snippet, db ?? undefined) });
  const customized = { ...snippetTemplates.DEFAULT_SQL_SNIPPETS[0], body: "SELECT 1;" };
  for (const db of ["postgres", "sqlserver", "oracle"]) snippetBodies.push({ id: customized.id, dbType: db, customBody: customized.body, body: snippetTemplates.resolveSqlSnippetBodyForDatabase(customized, db) });
  const SNIPPET_PREFIXES = ["sel", "s", "SEL", "ins", "upd", "cte", "join", "case", "ct", "ex", "nex", "at", "ci", "zz", "", "match", "m", "tab", "p", "facet"];
  const CUSTOM_SNIPPETS = [{ id: "c1", label: "select all", prefix: "sel", body: "SELECT *\nFROM ${1:table};" }, { id: "c2", label: "disabled one", prefix: "dis", body: "SELECT 2", enabled: false }, { id: "c3", label: "Count rows", prefix: "cnt", body: "select count(*) from ${table}" }];
  const snippetItems = [];
  for (const prefix of SNIPPET_PREFIXES) for (const keywordCase of [undefined, "upper", "lower", "preserve"]) for (const db of [undefined, "postgres", "mysql", "sqlserver", "manticoresearch"]) {
    for (const set of ["default", "custom"]) {
      const snippets = set === "default" ? (db === "manticoresearch" ? allSnippets : snippetTemplates.DEFAULT_SQL_SNIPPETS) : CUSTOM_SNIPPETS;
      snippetItems.push({ prefix, keywordCase: keywordCase ?? null, dbType: db ?? null, snippets: set, items: SC.buildSnippetItemsForTest(prefix, snippets, keywordCase, db).map(itemView) });
    }
  }

  // CodeMirror snippet() tab stops: insert, then Tab (nextSnippetField) until it declines.
  const TAB_STOP_BODIES = ["SELECT *\nFROM ${1:table} t", "SELECT ${1:columns}\nFROM ${2:table}\nWHERE ${3:condition};", "INSERT INTO ${table} (${columns})\nVALUES (${values});", "${2:b} then ${1:a}", "CASE\n  WHEN ${1:cond} THEN ${2:value}\n  ELSE ${3:default}\nEND${0}", "plain text, no fields", "${1:x} + ${1:x}", "f(${1}) ${0:done}", "SELECT #{1:a}", "a ${1:b ${2:c}} d", "\\${1:not a field} ${1:field}", "${name}", "line1\n${1:x}\nline3", "${1}${2}${3}"];
  const tabStops = [];
  for (const body of TAB_STOP_BODIES) for (const [doc, from, to] of [["", 0, 0], ["  sel", 2, 5], ["SELECT 1;\n", 10, 10]]) {
    let state = EditorState.create({ doc, extensions: [indentUnit.of("  ")] });
    const view = {
      get state() {
        return state;
      },
      dispatch(tr) {
        state = tr.state ?? state.update(tr).state;
      },
    };
    autocomplete.snippet(body)(view, { label: body }, from, to);
    const steps = [{ doc: state.doc.toString(), selection: state.selection.ranges.map((r) => [r.from, r.to]) }];
    for (let i = 0; i < 8; i++) {
      const moved = autocomplete.nextSnippetField({ state, dispatch: (tr) => (state = tr.state) });
      if (!moved) break;
      steps.push({ doc: state.doc.toString(), selection: state.selection.ranges.map((r) => [r.from, r.to]) });
    }
    const back = [];
    for (let i = 0; i < 8; i++) {
      const moved = autocomplete.prevSnippetField({ state, dispatch: (tr) => (state = tr.state) });
      if (!moved) break;
      back.push({ selection: state.selection.ranges.map((r) => [r.from, r.to]) });
    }
    tabStops.push({ body, doc, from, to, steps, shiftTab: back });
  }

  // INSERT value hints
  const HINT_SQL = ["INSERT INTO orders (id, status) VALUES (1, 'open')", "INSERT INTO orders VALUES (1, 2, 'open', 9.5, now(), NULL)", "INSERT INTO orders (id, status) VALUES (1, 'a'), (2, 'b')", "INSERT INTO sales.invoices VALUES (1, 2, '2026-01-01', 3)", "INSERT INTO orders (id, status) VALUES (1, f(2, 3))", "INSERT INTO missing VALUES (1)", "INSERT INTO orders (id) SELECT 1", "SELECT 1; INSERT INTO categories VALUES (1, NULL, 'x'); SELECT 2", "insert into \"Order Details\" values (1, 2, 3.5)", "INSERT INTO orders (id, status) VALUES (1", "INSERT INTO orders (id, status, total) VALUES (1, 'x')", "REPLACE INTO orders (id) VALUES (1)"];
  const pg = schemas.postgres;
  const resolveTableColumns = (table, schema) => {
    const cols = pg.columnsByTable[schema ? `${schema}.${table}` : table] ?? pg.columnsByTable[`public.${table}`];
    return cols?.map((c) => c.name);
  };
  const insertHintCases = [];
  for (const sql of HINT_SQL) {
    for (const dialectId of ["mysql", "postgres"]) insertHintCases.push({ sql, dialectId, fn: "parseInsertValuesClauses", result: insertHints.parseInsertValuesClauses(sql, dialectId) });
    insertHintCases.push({ sql, fn: "parseInsertValueHints", tableColumns: "postgres", result: insertHints.parseInsertValueHints(sql, { resolveTableColumns }) });
    insertHintCases.push({ sql, fn: "parseInsertValueHints", tableColumns: null, result: insertHints.parseInsertValueHints(sql) });
    insertHintCases.push({ sql, fn: "insertValueHintsNeedTableColumns", result: insertHints.insertValueHintsNeedTableColumns(sql) });
    for (const cursor of [0, Math.floor(sql.length / 2), sql.length]) insertHintCases.push({ sql, fn: "parseInsertValueHintsAtCursor", cursor, tableColumns: "postgres", result: insertHints.parseInsertValueHintsAtCursor(sql, cursor, { resolveTableColumns }) });
    insertHintCases.push({ sql, fn: "expandToSqlStatementWindow", from: 0, to: sql.length, result: insertHints.expandToSqlStatementWindow(sql, 0, sql.length) });
  }
  const supportsInsertHints = (await importVue("lib/editor/codemirrorInsertValueHints.ts")).supportsInsertValueHints;
  const insertHintSupport = [...DATABASE_TYPES, null, ""].map((db) => ({ dbType: db, supported: supportsInsertHints(db) }));

  // signature help
  const SIG_SQL = ["SELECT SUBSTRING(|", "SELECT SUBSTRING(name, |", "SELECT COALESCE(a, b, |)", "SELECT DATE_FORMAT(created_at, |)", "SELECT ROUND(total|)", "SELECT UPPER(CONCAT(a, |))", "SELECT CONCAT(a, UPPER(|))", "SELECT count(|", "SELECT f(')', |", "SELECT DATEADD(day, |", "SELECT toDate(|", "SELECT quantile(0.5)(|", "SELECT IFNULL(|", "SELECT REPLACE(a, 'b', |", "SELECT NVL(|", "SELECT unknown_fn(|", "SELECT 1|", "SELECT calc_tax(|", "SELECT JSON_EXTRACT(doc, |", "SELECT CAST(x AS |"];
  const signatureHelp = [];
  for (const template of SIG_SQL) for (const db of [...Object.keys(DIALECTS), "doris", undefined]) {
    const cursor = template.indexOf("|");
    const sql = template.slice(0, cursor) + template.slice(cursor + 1);
    signatureHelp.push({ sql, cursor, dbType: db ?? null, help: SC.getSqlFunctionSignatureHelp(sql, cursor, db) });
  }

  // hover DDL (QE hoverTooltip(resolveSqlHoverTooltip) → buildHoverTableSql with the table's columns)
  const hoverColumns = (db, table) => (schemas[db].columnsByTable[table] ?? []).map((c, i) => ({ name: c.name, data_type: c.dataType, is_nullable: c.isNullable, column_default: i === 0 ? null : c.dataType.startsWith("varchar") ? "''" : null, is_primary_key: i === 0, extra: i === 0 && db === "mysql" ? "auto_increment" : null, ...(c.comment ? { comment: c.comment } : {}) }));
  const hoverCases = [];
  for (const db of Object.keys(DIALECTS)) for (const table of TABLES.filter(([, , schema]) => !schema).slice(0, 6).map(([n]) => n)) {
    const name = db === "oracle" && /^[a-z_]+$/.test(table) ? table.toUpperCase() : table;
    const qualified = schemas[db].currentSchema ? `${schemas[db].currentSchema}.${name}` : name;
    const columns = hoverColumns(db, name);
    const indexes = [{ name: `pk_${name}`, columns: [columns[0]?.name ?? "id"], is_unique: true, is_primary: true }, ...(columns[1] ? [{ name: `idx_${name}_2`, columns: [columns[1].name], is_unique: false, is_primary: false }] : [])];
    hoverCases.push({ dbType: db, qualifiedName: qualified, columns, indexes, tableComment: table === "orders" ? "Customer orders" : null, sql: hover.buildHoverTableSql(qualified, columns, indexes, table === "orders" ? "Customer orders" : undefined) });
  }
  const DDL_SAMPLES = ["CREATE TABLE `orders` (\n  `id` bigint NOT NULL AUTO_INCREMENT,\n  `status` varchar(20) DEFAULT NULL,\n  PRIMARY KEY (`id`)\n) ENGINE=InnoDB AUTO_INCREMENT=42 DEFAULT CHARSET=utf8mb4;", "CREATE TABLE public.orders (\n    id bigint NOT NULL,\n    status character varying(20)\n);\nALTER TABLE ONLY public.orders\n    ADD CONSTRAINT orders_pkey PRIMARY KEY (id);", "CREATE TABLE [dbo].[orders](\n\t[id] [bigint] IDENTITY(1,1) NOT NULL,\n\t[status] [nvarchar](20) NULL\n) ON [PRIMARY]\nGO", "create table t (a int)", ""];
  const hoverDdl = DDL_SAMPLES.map((ddl) => ({ ddl, sanitized: hover.sanitizeHoverDdl(ddl), preview: hover.ddlForHoverPreview(ddl), reformatted: hover.reformatHoverDdl(ddl), reformattedQualified: hover.reformatHoverDdl(ddl, "public.orders"), aligned: hover.normalizeAlignedSqlWhitespace(ddl) }));
  const hoverQuote = ["orders", "Order Details", 'a"b', "public.orders", "s.Order Details", "a.b.c"].map((name) => ({ name, quoted: hover.quoteIdentifier(name), qualified: hover.quoteQualifiedName(name) }));
  const hoverSearchCases = [];
  for (const [text, query] of [["SELECT id FROM orders WHERE id = 1", "id"], ["abcABCabc", "abc"], ["aaa", "aa"], ["x", ""], ["Order Details", "order d"], ["多字节 文本 多", "多"]]) hoverSearchCases.push({ text, query, matches: hoverSearch.findHoverSearchMatches(text, query) });

  // semantic model, references, alias highlights
  const semanticModel = [];
  for (const fixture of SQL_SEMANTIC_BASELINE_FIXTURES) {
    const { sql, cursor } = sqlFixtureCursor(fixture.sql);
    for (const db of [fixture.databaseType ?? "postgres", "mysql"]) {
      const model = buildSqlSemanticModel(sql, cursor, { databaseType: db });
      semanticModel.push({ name: `${fixture.name} (${db})`, sql, cursor, dbType: db, model: stripTokens(model), completionScope: semanticCompletion.sqlSemanticCompletionScope(model), referencedTables: semanticCompletion.sqlSemanticReferencedTables(model) });
    }
  }
  const aliasHighlights = [];
  for (const template of [...TEMPLATES.slice(8, 36), ...STAR_CASES]) for (const db of ["postgres", "mysql", "sqlserver"]) {
    const { sql } = template.includes("|") ? fill(template, db) : { sql: template.replaceAll("Q", DIALECTS[db].quote) };
    aliasHighlights.push({ sql, dbType: db, groups: sqlAliasHighlightGroups(sql, { databaseType: db }) });
  }

  // diagnostics
  const ERROR_MESSAGES = ["ERROR: syntax error at or near \"FORM\"\n  Position: 10", "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near 'FORM t' at line 1", "line 2:5: mismatched input", "ORA-00923: FROM keyword not found where expected", "Incorrect syntax near 'FORM'.", "near \"FORM\": syntax error", "Syntax error at line 3, column 7", "nothing useful"];
  const ERROR_SQL = ["SELECT * FORM t", "SELECT 1;\nSELECT * FORM t", "SELECT a,\n  b\nFORM t"];
  const sqlErrorCases = [];
  for (const message of ERROR_MESSAGES) {
    const location = sqlDiagnostics.parseSqlErrorLocation(message);
    for (const sql of ERROR_SQL) sqlErrorCases.push({ message, sql, location, offset: location ? sqlDiagnostics.lineColumnToOffset(sql, location) : null, range: sqlDiagnostics.sqlErrorDecorationRange(sql, message) });
  }
  const sqlMatchesEditor = [["SELECT 1", "SELECT 1"], ["SELECT 1", "SELECT 1;"], ["SELECT 1 ", "SELECT 1"], ["select 1", "SELECT 1"], ["SELECT 1\r\n", "SELECT 1\n"]].map(([editorSql, executedSql]) => ({ editorSql, executedSql, matches: sqlDiagnostics.sqlErrorSqlMatchesEditor(editorSql, executedSql) }));
  const MYSQL_ROUTINES = ["CREATE PROCEDURE p()\nBEGIN\n  SELECT 1;\nEND", "CREATE PROCEDURE p()\nBEGIN\n  IF x THEN\n    SELECT 1;\nEND", "CREATE FUNCTION f() RETURNS INT\nBEGIN\n  DECLARE x INT;\n  RETURN x;\nEND", "DELIMITER //\nCREATE PROCEDURE p() BEGIN SELECT 1; END //\nDELIMITER ;", "BEGIN\n  LOOP\n    SELECT 1;\n  END LOOP;\nEND", "CREATE PROCEDURE p() BEGIN WHILE 1 DO SELECT 1; END WHILE; END", "CREATE PROCEDURE p() BEGIN CASE x WHEN 1 THEN SELECT 1; END; END"];
  const mysqlRoutineCases = MYSQL_ROUTINES.map((sql) => ({ sql, analysis: mysqlRoutine.analyzeMysqlRoutineSyntax(sql) }));
  const mysqlRoutineSupport = [undefined, "", "mysql", "mariadb", "tidb", "oceanbase-mysql", "doris"].map((p) => ({ driverProfile: p ?? null, supported: mysqlRoutine.supportsMysqlRoutineSyntaxDiagnostics(p) }));
  const ORACLE_SOURCES = ["BEGIN\n  NULL;\nEND;", "BEGIN\n  IF x THEN\n    NULL;\nEND;", "CREATE OR REPLACE PROCEDURE p IS\nBEGIN\n  NULL;\nEND p;", "DECLARE\n  v NUMBER;\nBEGIN\n  v := 1\nEND;", "SELECT * FROM dual", "BEGIN\n  FOR r IN (SELECT 1 FROM dual) LOOP\n    NULL;\n  END LOOP;\nEND;", "CREATE PACKAGE pkg AS\n  PROCEDURE p;\nEND pkg;", "CREATE TABLE t (\n  id NUMBER NOT NULL DEFAULT 1,\n  name VARCHAR2(20) DEFAULT 'x' NOT NULL\n)", "ALTER TABLE t ADD (flag CHAR(1) NOT NULL DEFAULT 'N')", "ALTER TABLE t ADD COLUMN c NUMBER NULL DEFAULT 0", "CREATE GLOBAL TEMPORARY TABLE g (a INT NOT NULL DEFAULT 0, CONSTRAINT pk PRIMARY KEY (a))", "CREATE TABLE ok (a INT DEFAULT 0 NOT NULL);\nCREATE TABLE bad (b INT NOT NULL DEFAULT 0);"];
  const oracleSyntaxCases = [];
  for (const source of ORACLE_SOURCES) for (const db of ["oracle", "dameng", "postgres"]) oracleSyntaxCases.push({ source, dbType: db, diagnostics: oracleSyntax.buildOracleSyntaxDiagnostics(source, db) });
  const oracleSupport = [...DATABASE_TYPES, null].map((db) => ({ dbType: db, supported: oracleSyntax.supportsOracleSyntaxDiagnostics(db ?? undefined) }));
  const diagnosticGates = [];
  for (const template of [...TEMPLATES.slice(0, 30), "SELECT * FROM orders WHERE |'x'"]) for (const db of ["postgres", "mysql", "oracle"]) {
    const { sql, cursor } = fill(template, db);
    diagnosticGates.push({ sql, cursor, dbType: db, shouldRun: semanticDiagnostics.shouldRunSqlSemanticDiagnostics(sql, cursor, { databaseType: db }), inputContext: semanticDiagnostics.isSqlSemanticDiagnosticInputContext(sql, cursor, { databaseType: db }) });
  }
  const virtualTables = [];
  for (const table of [{ name: "dual" }, { name: "DUAL" }, { name: "sqlite_master" }, { name: "tables", schema: "information_schema" }, { name: "pg_class", schema: "pg_catalog" }, { name: "orders" }, { name: "sysobjects", schema: "sys" }, { name: "numbers", schema: "system" }]) for (const db of ["oracle", "sqlite", "postgres", "mysql", "sqlserver", "clickhouse", undefined]) virtualTables.push({ table, dbType: db ?? null, virtual: semanticDiagnostics.isSqlVirtualTableReference(table, db) });

  // intention actions
  const INTENT_INPUTS = ["SELECT id| FROM orders o", "SELECT o.id| FROM orders o", "SELECT * |FROM orders", "SELECT *| FROM orders o JOIN customers c ON c.id = o.customer_id", "SELECT name|, total FROM orders o JOIN customers c ON c.id = o.customer_id", "SELECT `o`.`id|` FROM orders AS o", "SELECT \"o\".\"id|\" FROM orders o", "SELECT id FROM orders| o", "UPDATE orders SET status| = 1", "SELECT a.b.c| FROM t", "SELECT id|", "SELECT count(*)| FROM orders"];
  const intentionCases = [];
  for (const input of INTENT_INPUTS) for (const db of ["mysql", "postgres", "sqlserver", undefined]) {
    const { sql, cursor } = sqlFixtureCursor(input);
    intentionCases.push({ sql, cursor, dbType: db ?? null, actions: intentions.analyzeIntentionActions({ sql, cursor, databaseType: db }) });
  }
  for (const [input, sel] of [["SELECT id, name, total FROM orders o", [7, 21]], ["SELECT id, total FROM orders o JOIN customers c ON 1=1", [7, 17]]]) for (const db of ["mysql", "postgres"]) {
    intentionCases.push({ sql: input, cursor: sel[1], selection: { from: sel[0], to: sel[1] }, dbType: db, actions: intentions.analyzeIntentionActions({ sql: input, cursor: sel[1], databaseType: db, selection: { from: sel[0], to: sel[1] } }) });
  }
  const expandWildcard = [];
  for (const sql of ["SELECT * FROM orders", "SELECT * FROM orders o JOIN customers c ON 1=1", "SELECT o.* FROM orders o", "SELECT id FROM orders"]) for (const db of ["mysql", "postgres"]) {
    const cursor = Math.max(0, sql.indexOf("*") + 1);
    const ctx = intentions.prepareExpandWildcardContext(sql, cursor, db);
    let replacement = null;
    if (ctx) {
      replacement = await intentions.buildExpandWildcardReplacement(db, ctx.rowSources, async (source) => (schemas.postgres.columnsByTable[`public.${source.name}`] ?? []).map((c) => c.name));
    }
    expandWildcard.push({ sql, cursor, dbType: db, context: ctx ? { starSpan: ctx.starSpan ?? null, rowSources: ctx.rowSources.map((s) => ({ name: s.name, alias: s.alias ?? null, kind: s.kind })) } : null, replacement });
  }

  // ------------------------------------------------------------ Vue spec calls
  const { calls, summary } = await runSpecs(SPECS);
  // Semantic models lose their token list (the `tokens` key replays the tokenizer).
  const { specCalls, skippedLarge, maxCallBytes } = groupSpecCalls(calls, { mapResult: (r) => (r && typeof r === "object" && "cursorIntent" in r ? stripTokens(r) : r) });

  const hashed = {
    "components/editor/QueryEditor.vue#SQL_FUNCTION_NAMES": fnNamesSource,
    "components/editor/QueryEditor.vue#shouldTriggerSqlCompletionForPosition": triggerFnSource,
    "components/editor/QueryEditor.vue#buildSqlCompletionResult": sfcDeclaration(qe, "buildSqlCompletionResult", "QueryEditor.vue"),
    "components/editor/QueryEditor.vue#buildCompletionResult": sfcDeclaration(qe, "buildCompletionResult", "QueryEditor.vue"),
    "components/editor/QueryEditor.vue#shouldBypassCompletionFilter": sfcDeclaration(qe, "shouldBypassCompletionFilter", "QueryEditor.vue"),
    "components/editor/QueryEditor.vue#completionItemsForBypassedFilter": sfcDeclaration(qe, "completionItemsForBypassedFilter", "QueryEditor.vue"),
    "components/editor/QueryEditor.vue#selectStarExpansionTargetForView": sfcDeclaration(qe, "selectStarExpansionTargetForView", "QueryEditor.vue"),
    "components/editor/QueryEditor.vue#markCompletionAccepted": sfcDeclaration(qe, "markCompletionAccepted", "QueryEditor.vue"),
    "components/editor/QueryEditor.vue#shouldApplyCompletionAsSnippet": sfcDeclaration(qe, "shouldApplyCompletionAsSnippet", "QueryEditor.vue"),
    "components/editor/QueryEditor.vue#insertColumnReplaceTo": sfcDeclaration(qe, "insertColumnReplaceTo", "QueryEditor.vue"),
  };
  for (const n of ["COMPLETION_STATS_MAX_ENTRIES", "recordCompletionSelection", "getHistoryBoost", "dedupeAndSort", "compareCompletionItems", "getTypePriorityBoost"]) hashed[`lib/sql/sqlCompletion.ts#${n}`] = sfcDeclaration(scPlain, n, "sqlCompletion.ts");

  return {
    generatedBy: SCRIPT,
    sourceHashes: Object.fromEntries(Object.entries(hashed).map(([k, v]) => [k, sha256(v)])),
    translations,
    dialects: Object.fromEntries(Object.keys(DIALECTS).map((db) => [db, { ...behaviorDialect(db), quote: DIALECTS[db].quote }])),
    schemas,
    // Task 6
    items,
    autoOpen,
    triggerPolicy,
    normalizeTriggerMode,
    triggerOrigins: origins,
    historyBoost,
    historyOrder,
    selectStar,
    condition,
    conditionHighlight,
    conditionQuote,
    conditionColumns,
    batchColumnSelection,
    identifierSearch: identifierSearchCases,
    pinyin: pinyinCases,
    presentation: presentationCases,
    presentationSort: sortCases,
    insertion: insertionCases,
    chainAfterAccept: chainCases,
    quoteIdentifier: quoteCases,
    cteDefinitions: cteCases,
    validFor: validForCases,
    tokens: tokenCases,
    statementWindow,
    tableNameSpans,
    // Task 7
    snippets: { defaults: snippetTemplates.DEFAULT_SQL_SNIPPETS, manticore: snippetTemplates.MANTICORESEARCH_SQL_SNIPPETS, bodies: snippetBodies, items: snippetItems, custom: CUSTOM_SNIPPETS },
    tabStops,
    insertHints: insertHintCases,
    insertHintSupport,
    signatureHelp,
    hover: { tables: hoverCases, ddl: hoverDdl, quote: hoverQuote, search: hoverSearchCases },
    semanticModel,
    aliasHighlights,
    diagnostics: { sqlError: sqlErrorCases, sqlMatchesEditor, mysqlRoutine: mysqlRoutineCases, mysqlRoutineSupport, oracleSyntax: oracleSyntaxCases, oracleSupport, gates: diagnosticGates, virtualTables },
    intentionActions: intentionCases,
    expandWildcard,
    specSummary: { specs: summary, maxCallBytes, skippedLarge },
    specCalls,
  };
}

/** The semantic model without its raw token list (the `tokens` key replays the tokenizer). */
function stripTokens(model) {
  const { tokens: _tokens, ...rest } = model;
  return toFixtureValue(rest);
}

const isMain = process.argv[1] && process.argv[1].endsWith("completion-parity.mjs");
if (isMain) {
  const fixture = await buildFixture();
  writeOrCheckCompact(OUTPUT, toFixtureValue(fixture), SCRIPT);
}
