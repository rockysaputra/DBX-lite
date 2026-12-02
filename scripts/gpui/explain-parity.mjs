#!/usr/bin/env node
// Records how Vue's explain-plan code behaves, as replayable cases for the GPUI port
// (crates/dbx-gpui/tests/explain_parsers.rs and the later explain tests; plan
// docs/superpowers/plans/2026-11-23-gpui-p4-1-explain-canvas.md Task 2). Paths are relative to
// apps/desktop/src:
//
// - lib/diagram/explainPlan.ts: `parseExplainResult` (postgres, mysql, sqlserver), `parseOracleExplainText`,
//   `sqlServerExplainResult`, `flattenExplainPlanNodes`.
// - lib/diagram/planCanvas.ts: `categorizePlanNode`, `parsePlanNumber`, `extractActualRows`, `buildPlanCanvas`,
//   `heatLevel`, `edgeStrokeWidth`, `formatPlanRows`.
// - lib/diagram/mysqlExplainCompatibility.ts: `mysqlExplainCompatibilityHint`.
// - components/explain/ExplainPlanDiagram.vue `costPercent` and `rowMismatch`, ExplainPlanViewer.vue
//   `tableCellText` (compiled verbatim) and its `rawContent` / `flatRows` logic (re-stated in `rawContentOf`,
//   hashed below).
// - `harvest`: every call the Vue specs postgresExplainPlan, sqlserverExplainPlan, sqlserverActualPlan,
//   oracleExplainPlan and diagram/planCanvas make into those modules (spec-harvest.mjs).
//
// Skipped (owner Q2): the Dameng, QuestDB and Doris parsers and dorisExplainPlan.spec.ts.
//
// Everything is JSON-safe: `undefined` is dropped from objects (a Rust replay reads a missing key as
// None) and NaN / Infinity are `{"$number": "NaN"}`. Plan cells are strings (the way the backend returns
// them), so the Rust side parses the same text; a plan number written `24000.0` in the cell prints
// as `24000` in `nodes` and in `rawContent`.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/explain-parity.mjs [--check]
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { DOMParser } from "@xmldom/xmldom";
import { ROOT, SRC, evalSfcDeclaration, exportedNames, importVue, sfcDeclaration, sfcScript, sha256, writeOrCheck } from "./parity-harness.mjs";
import { plain, prepareHarvest, runSpecs } from "./spec-harvest.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/explain-parity.json");
const SCRIPT = "scripts/gpui/explain-parity.mjs";
globalThis.DOMParser = DOMParser;

const harvest = prepareHarvest(
  {
    "lib/diagram/explainPlan.ts": "all",
    "lib/diagram/planCanvas.ts": "all",
  },
  {
    "lib/backend/api.ts": { names: exportedNames("lib/backend/api.ts") },
  },
);
await harvest.loadReal();

const ex = await importVue("lib/diagram/explainPlan.ts");
const pc = await importVue("lib/diagram/planCanvas.ts");
const mec = await importVue("lib/diagram/mysqlExplainCompatibility.ts");

const SPECS = [
  "lib/__tests__/query/postgresExplainPlan.spec.ts",
  "lib/__tests__/query/sqlserverExplainPlan.spec.ts",
  "lib/__tests__/query/sqlserverActualPlan.spec.ts",
  "lib/__tests__/query/oracleExplainPlan.spec.ts",
  "lib/diagram/__tests__/planCanvas.spec.ts",
];

const tryCall = (fn) => {
  try {
    return { result: plain(fn()) };
  } catch (error) {
    return { throws: String(error?.message ?? error) };
  }
};

const queryResult = (columns, rows, extra = {}) => ({ columns, rows, affected_rows: 0, execution_time_ms: 1, ...extra });

// ---------------------------------------------------------------------------------------------
// parse: parseExplainResult + the viewer's raw tab text (EPV:47-53)
// ---------------------------------------------------------------------------------------------
/** ExplainPlanViewer.vue `rawContent`, re-stated (the computed is not a declaration; hashed below). */
function rawContentOf(plan) {
  if (!plan?.raw) return "";
  if (typeof plan.raw === "string") return plan.raw;
  return JSON.stringify(plan.raw, null, 2);
}

function parseRecord(name, databaseType, result) {
  let plan;
  let error = null;
  try {
    plan = ex.parseExplainResult(databaseType, result);
  } catch (e) {
    error = String(e?.message ?? e);
  }
  return { name, databaseType, result: plain(result), nodes: plan ? plain(plan.nodes) : null, raw: plan ? plain(plan.raw) : null, rawContent: plan ? rawContentOf(plan) : null, error };
}

const pgResult = (text) => queryResult(["QUERY PLAN"], [[text]]);

const PG_CASES = [
  ["floats keep JS text", pgResult('[{"Plan":{"Node Type":"Sort","Startup Cost":24000.0,"Total Cost":24102.11,"Plan Rows":42000,"Plan Width":96,"Sort Key":["o.created_at DESC"],"Plans":[{"Node Type":"Seq Scan","Relation Name":"orders","Startup Cost":0.0,"Total Cost":18000.0,"Plan Rows":1200000,"Plan Width":96,"Filter":"(created_at >= \'2026-01-01\'::date)"}]}}]')],
  ["zero startup cost", pgResult('[{"Plan":{"Node Type":"Seq Scan","Relation Name":"t","Startup Cost":0.0,"Total Cost":18000.0,"Plan Rows":42000}}]')],
  ["exponent numbers", pgResult('[{"Plan":{"Node Type":"Result","Startup Cost":1e3,"Total Cost":1.5e3,"Plan Rows":1E2,"Plan Width":1e21}}]')],
  ["negative zero and long fractions", pgResult('[{"Plan":{"Node Type":"Result","Startup Cost":-0.0,"Total Cost":0.30000000000000004,"Plan Rows":123456789012345678,"Plan Width":0.1}}]')],
  ["string costs", pgResult('[{"Plan":{"Node Type":"Result","Startup Cost":"0","Total Cost":"5.5","Plan Rows":"7","Plan Width":" "}}]')],
  ["total cost only", pgResult('[{"Plan":{"Node Type":"Result","Total Cost":5}}]')],
  ["no costs", pgResult('[{"Plan":{"Node Type":"Result"}}]')],
  [
    "analyze plan",
    pgResult(
      JSON.stringify([
        {
          Plan: {
            "Node Type": "Sort",
            "Startup Cost": 24000.5,
            "Total Cost": 24102.11,
            "Plan Rows": 42000,
            "Plan Width": 96,
            "Actual Startup Time": 812.44,
            "Actual Total Time": 851.09,
            "Actual Rows": 84000,
            "Actual Loops": 1,
            "Sort Key": ["o.created_at DESC", "o.id"],
            Plans: [
              {
                "Node Type": "Hash Join",
                "Join Type": "Inner",
                "Startup Cost": 0.29,
                "Total Cost": 23800,
                "Plan Rows": 42000,
                "Actual Startup Time": 12.5,
                "Actual Total Time": 700.25,
                "Actual Rows": 84000,
                "Actual Loops": 1,
                Plans: [
                  { "Node Type": "Seq Scan", "Relation Name": "orders", "Startup Cost": 0.01, "Total Cost": 18000, "Plan Rows": 1200000, Filter: "(created_at >= '2026-01-01'::date)", "Actual Startup Time": 0.011, "Actual Total Time": 402.9, "Actual Rows": 1187423, "Actual Loops": 1 },
                  { "Node Type": "Index Scan", "Relation Name": "customers", "Index Name": "idx_customers_region", "Startup Cost": 0.29, "Total Cost": 1100, "Plan Rows": 18500, "Actual Startup Time": 0.02, "Actual Total Time": 0.31, "Actual Rows": 5, "Actual Loops": 3700 },
                ],
              },
            ],
          },
          "Planning Time": 0.482,
          "Execution Time": 862.104,
        },
      ]),
    ),
  ],
  ["analyze details order", pgResult('[{"Plan":{"Node Type":"Nested Loop","Join Type":"Left","Filter":"(a = 1)","Sort Key":["x"],"Total Cost":1,"Actual Rows":0,"Actual Loops":2,"Actual Startup Time":0.5,"Actual Total Time":1.5},"Planning Time":1.0,"Execution Time":2.250}]')],
  ["loops thresholds", pgResult('[{"Plan":{"Node Type":"A","Actual Loops":1},"x":1},{"Plan":{"Node Type":"B","Actual Loops":2}},{"Plan":{"Node Type":"C","Actual Loops":"3"}},{"Plan":{"Node Type":"D","Actual Loops":1.5}},{"Plan":{"Node Type":"E","Actual Loops":"abc"}},{"Plan":{"Node Type":"F","Actual Loops":0}}]')],
  ["actual time needs both", pgResult('[{"Plan":{"Node Type":"A","Actual Startup Time":1.0},"Planning Time":0.0},{"Plan":{"Node Type":"B","Actual Total Time":2.0,"Actual Startup Time":0.0}}]')],
  ["several plans", pgResult('[{"Plan":{"Node Type":"Result","Total Cost":1},"Planning Time":0.1},{"Plan":{"Node Type":"Limit","Total Cost":2,"Plans":[{"Node Type":"Seq Scan","Relation Name":"t","Total Cost":1}]},"Execution Time":0.2}]')],
  ["bare object plan", pgResult('{"Node Type":"Seq Scan","Relation Name":"t","Total Cost":3,"Plan Rows":9}')],
  ["object with Plan, not array", pgResult('{"Plan":{"Node Type":"Result","Total Cost":3},"Planning Time":0.25}')],
  ["no node type", pgResult('[{"Plan":{"Relation Name":"t","Total Cost":3}}]')],
  ["odd field types", pgResult('[{"Plan":{"Node Type":7,"Relation Name":12,"Index Name":true,"Filter":"","Join Type":"","Sort Key":[],"Total Cost":2,"Plan Rows":null,"Plan Width":[1]}}]')],
  ["sort key mixed values", pgResult('[{"Plan":{"Node Type":"Sort","Sort Key":[1,"a",null,true,[2,3],{"k":1}],"Total Cost":1}}]')],
  ["children that are not objects", pgResult('[{"Plan":{"Node Type":"Append","Total Cost":1,"Plans":[1,null,"x",[],{"Node Type":"Seq Scan","Total Cost":1}]}}]')],
  ["Plans is not an array", pgResult('[{"Plan":{"Node Type":"Append","Plans":{"Node Type":"x"}}}]')],
  ["array of scalars", pgResult("[1,null,[2]]")],
  ["empty array", pgResult("[]")],
  ["scalar JSON", pgResult("42")],
  ["null JSON", pgResult("null")],
  ["non-JSON text cell", pgResult("Seq Scan on orders  (cost=0.00..18000.00 rows=1200000 width=96)")],
  ["no rows", queryResult(["QUERY PLAN"], [])],
  ["empty row", queryResult(["QUERY PLAN"], [[]])],
  ["null cell", queryResult(["QUERY PLAN"], [[null]])],
  ["unicode and escapes in raw", pgResult('[{"Plan":{"Node Type":"Seq Scan","Relation Name":"名前\\n\\"q\\"\\u0001\\u007f/","Total Cost":1.0}}]')],
  ["object cell (already parsed)", queryResult(["QUERY PLAN"], [[[{ Plan: { "Node Type": "Result", "Plan Rows": 1 } }]]])],
  ["second column ignored", queryResult(["a", "b"], [["[]", '[{"Plan":{"Node Type":"x"}}]']])],
];

const MYSQL_CASES = [
  [
    "nested loop with tables",
    pgResult(
      JSON.stringify({
        query_block: {
          select_id: 1,
          cost_info: { query_cost: "12.34" },
          nested_loop: [
            { table: { table_name: "c", access_type: "ALL", rows_examined_per_scan: 100, rows_produced_per_join: 100, cost_info: { read_cost: "1.0", eval_cost: "2.0", prefix_cost: "3.0" }, used_columns: ["id", "name"], attached_condition: "(`c`.`id` > 5)" } },
            { table: { table_name: "o", access_type: "ref", key: "idx_o", rows_examined_per_scan: 3, cost_info: { query_cost: "0.5" }, using_index: true } },
          ],
        },
      }),
    ),
  ],
  [
    "ordering over grouping over nested loop",
    pgResult(
      JSON.stringify({
        query_block: {
          select_id: 1,
          cost_info: { query_cost: 18000.0 },
          ordering_operation: {
            using_filesort: true,
            grouping_operation: {
              using_temporary_table: true,
              nested_loop: [{ table: { table_name: "a", access_type: "index", key: "PRIMARY", rows_examined_per_scan: 0, rows_produced_per_join: 55, using_index: true } }, { nested_loop: [{ table: { table_name: "b", access_type: "eq_ref" } }] }, { table: { access_type: "range", cost_info: { eval_cost: "9" } } }],
            },
          },
        },
      }),
    ),
  ],
  ["single table in the block", pgResult('{"query_block":{"select_id":1,"message":"no matching row in const table","table":{"table_name":"t","access_type":"const","cost_info":{"query_cost":"","read_cost":"4.5"},"attached_condition":"","used_columns":[]}}}')],
  ["no query_block wrapper", pgResult('{"select_id":3,"cost_info":{"query_cost":"1.00"},"table":{"table_name":"t","rows_produced_per_join":8}}')],
  ["union and duplicates and materialized", pgResult('{"query_block":{"select_id":1,"duplicates_removal":{"union_result":{"table_name":"<union1,2>","access_type":"ALL"},"materialized_from_subquery":{"select_id":2,"message":"Impossible WHERE"}}}}')],
  ["every wrapper key order", pgResult('{"query_block":{"materialized_from_subquery":{"select_id":9},"union_result":{"select_id":8},"duplicates_removal":{"select_id":7},"grouping_operation":{"select_id":6},"ordering_operation":{"select_id":5},"nested_loop":[{"select_id":4}],"table":{"table_name":"t"}}}')],
  ["numeric and odd values", pgResult('{"query_block":{"select_id":"2","cost_info":{"query_cost":0.0},"table":{"table_name":"t","access_type":7,"rows_examined_per_scan":"","rows_produced_per_join":"12","key":false,"using_index":"yes","used_columns":[1,"b"],"attached_condition":0}}}')],
  ["nested loop of non-objects", pgResult('{"query_block":{"select_id":1,"nested_loop":[1,null,"x",{"table":{"table_name":"t"}}]}}')],
  ["nested_loop is not an array", pgResult('{"query_block":{"select_id":1,"nested_loop":{"table":{"table_name":"t"}}}}')],
  ["empty object", pgResult("{}")],
  ["array root", pgResult('[{"query_block":{"select_id":1}}]')],
  ["non-JSON text cell", pgResult("id\tselect_type\ttable\n1\tSIMPLE\tt")],
  ["no rows", queryResult(["EXPLAIN"], [])],
  ["null cell", queryResult(["EXPLAIN"], [[null]])],
  ["object cell", queryResult(["EXPLAIN"], [[{ query_block: { select_id: 1 } }]])],
];

const showplan = (stmt) => `<ShowPlanXML xmlns="http://schemas.microsoft.com/sqlserver/2004/07/showplan" Version="1.5"><BatchSequence><Batch><Statements>${stmt}</Statements></Batch></BatchSequence></ShowPlanXML>`;
const SQLSERVER_CASES = [
  ["estimated with bracketed identifiers", queryResult(["Microsoft SQL Server 2005 XML Showplan"], [[showplan('<StmtSimple><QueryPlan><RelOp NodeId="0" PhysicalOp="Clustered Index Scan" LogicalOp="Clustered Index Scan" EstimateRows="10" EstimatedTotalSubtreeCost="0.5" AvgRowSize="40"><IndexScan><Object Database="[d]" Schema="[dbo]" Table="[or]]ders]" Index="[PK_orders]" /></IndexScan></RelOp></QueryPlan></StmtSimple>')]])],
  ["nested loops with seek predicates", queryResult(["XML"], [[showplan('<StmtSimple><QueryPlan><RelOp NodeId="0" PhysicalOp="Nested Loops" LogicalOp="Inner Join" EstimateRows="5" EstimatedTotalSubtreeCost="1.5" AvgRowSize="30"><NestedLoops><RelOp NodeId="1" PhysicalOp="Index Seek" LogicalOp="Index Seek" EstimateRows="1" EstimatedRowsRead="4" EstimateIO="0.003" EstimateCPU="0.0001" EstimatedTotalSubtreeCost="0.01"><IndexScan><Object Schema="[dbo]" Table="[a]" Index="[ix_a]" /><SeekPredicates><SeekPredicateNew><SeekKeys><Prefix><RangeExpressions><ScalarOperator ScalarString="[a].[x]=(1)" /></RangeExpressions></Prefix></SeekKeys></SeekPredicateNew></SeekPredicates></IndexScan></RelOp><RelOp NodeId="2" PhysicalOp="Table Scan" LogicalOp="Table Scan" EstimateRows="5" EstimatedTotalSubtreeCost="1.2"><TableScan><Object Schema="[dbo]" Table="[b]" /><Predicate><ScalarOperator ScalarString="[b].[y]=(2)" /></Predicate></TableScan></RelOp></NestedLoops></RelOp></QueryPlan></StmtSimple>')]])],
  ["actual and parallel", queryResult(["XML"], [[showplan('<StmtSimple><QueryPlan DegreeOfParallelism="2"><RelOp NodeId="0" PhysicalOp="Parallelism" LogicalOp="Gather Streams" EstimateRows="100" EstimatedTotalSubtreeCost="1.0"><RunTimeInformation><RunTimeCountersPerThread Thread="1" ActualRows="60" ActualExecutions="1" ActualElapsedms="10" ActualCPUms="4" /><RunTimeCountersPerThread Thread="2" ActualRows="40" ActualExecutions="1" ActualElapsedms="11" ActualCPUms="5" /></RunTimeInformation><Parallelism><RelOp NodeId="1" PhysicalOp="Index Scan" LogicalOp="Index Scan" EstimateRows="100" EstimatedTotalSubtreeCost="0.8"><RunTimeInformation><RunTimeCountersPerThread Thread="1" ActualRows="60" ActualExecutions="1" /><RunTimeCountersPerThread Thread="2" ActualRows="40" ActualExecutions="1" /></RunTimeInformation><IndexScan><Object Table="[t]" /></IndexScan></RelOp></Parallelism></RelOp></QueryPlan></StmtSimple>')]])],
  ["two statements", queryResult(["XML"], [[showplan('<StmtSimple><QueryPlan><RelOp NodeId="0" PhysicalOp="Constant Scan" LogicalOp="Constant Scan" EstimateRows="1" EstimatedTotalSubtreeCost="0.0000001" /></QueryPlan></StmtSimple><StmtSimple><QueryPlan><RelOp NodeId="0" PhysicalOp="Compute Scalar" LogicalOp="Compute Scalar" EstimateRows="1" EstimatedTotalSubtreeCost="0" /></QueryPlan></StmtSimple>')]])],
  ["plan in a later column", queryResult(["a", "b"], [["x", showplan('<StmtSimple><QueryPlan><RelOp PhysicalOp="Top" /></QueryPlan></StmtSimple>')]])],
  ["not XML", queryResult(["XML"], [["plain text"]])],
  ["no rows", queryResult(["XML"], [])],
  ["null cell", queryResult(["XML"], [[null]])],
];

function parseFixture(harvested) {
  const records = [];
  for (const [name, result] of PG_CASES) records.push(parseRecord(`postgres: ${name}`, "postgres", result));
  for (const [name, result] of MYSQL_CASES) records.push(parseRecord(`mysql: ${name}`, "mysql", result));
  // The ANALYZE plan and the SQL Server inputs also run as postgres/mysql for the type-specific ones above;
  // the same cell through the other parser is a cheap corpus (a MySQL plan through the PG parser and back).
  for (const [name, result] of MYSQL_CASES.slice(0, 3)) records.push(parseRecord(`postgres (mysql cell): ${name}`, "postgres", result));
  for (const [name, result] of PG_CASES.slice(0, 3)) records.push(parseRecord(`mysql (postgres cell): ${name}`, "mysql", result));
  for (const [name, result] of SQLSERVER_CASES) records.push(parseRecord(`sqlserver: ${name}`, "sqlserver", result));
  // Every parseExplainResult call a Vue spec makes (the spec inputs), recorded again with the viewer's raw text.
  for (const c of harvested.filter((h) => h.fn === "parseExplainResult")) records.push(parseRecord(`spec ${c.test}`, c.args[0], c.args[1]));
  return records;
}

// ---------------------------------------------------------------------------------------------
// oracle, sqlserverResult, mysqlCompat
// ---------------------------------------------------------------------------------------------
const ORACLE_HEADER = `Plan hash value: 1

-----------------------------------------------------------------------------------------
| Id  | Operation                     | Name    | Rows  | Bytes | Cost (%CPU)| Time     |
-----------------------------------------------------------------------------------------`;
const ORACLE_TEXTS = [
  ["spec plan with continuation predicates", `${ORACLE_HEADER}
|   0 | SELECT STATEMENT              |         |     1 |    34 |     5   (0)| 00:00:01 |
|   1 |  NESTED LOOPS                 |         |     1 |    34 |     5   (0)| 00:00:01 |
|*  2 |   TABLE ACCESS BY INDEX ROWID | USER$   |     1 |    28 |     3   (0)| 00:00:01 |
|*  3 |    INDEX RANGE SCAN           | I_USER1 |     3 |       |     1   (0)| 00:00:01 |
|   4 |   TABLE ACCESS FULL           | TS$     |  1200K|   96M |    12   (0)| 00:00:01 |
-----------------------------------------------------------------------------------------

Predicate Information (identified by operation id):
---------------------------------------------------

   2 - filter("U"."TYPE#"=1 AND "U"."USER#">0)
   3 - access("U"."NAME" LIKE 'S%' AND
       "U"."CREATED_AT">=TO_DATE(' 2025-12-01 00:00:00',
       'syyyy-mm-dd hh24:mi:ss'))
       filter("U"."NAME" LIKE 'S%')
   9 - filter(1=1)`],
  ["Note stops predicate reading", `${ORACLE_HEADER}
|   0 | SELECT STATEMENT  |         |     1 |    34 |     5   (0)| 00:00:01 |
|   1 |  TABLE ACCESS FULL| T       |     1 |    34 |     5   (0)| 00:00:01 |
-----------------------------------------------------------------------------------------

Predicate Information (identified by operation id):
---------------------------------------------------

   1 - filter("A"=1)

Note
-----
   - dynamic statistics used: dynamic sampling (level=2)
   2 - filter("B"=2)`],
  ["no header", "Plan hash value: 1\nnothing here"],
  ["empty text", ""],
  ["index vs table access", `${ORACLE_HEADER}
|   0 | SELECT STATEMENT            |         |     1 |       |     2   (0)| 00:00:01 |
|   1 |  TABLE ACCESS BY INDEX ROWID| ORDERS  |     1 |    30 |     2   (0)| 00:00:01 |
|   2 |   INDEX UNIQUE SCAN         | PK_ORD  |     1 |       |     1   (0)| 00:00:01 |
|   3 |  INDEX FAST FULL SCAN       | IX_B    |     9 |       |     1   (0)|          |
|   4 |  HASH JOIN                  |         |       |       |            |          |
|   5 |   VIEW                      | V       |     1 |       |            |          |
-----------------------------------------------------------------------------------------`],
  ["two roots and deep indent", `${ORACLE_HEADER}
|   0 | A            |         |     1 |    34 |     5   (0)| 00:00:01 |
|   1 |  B           |         |     1 |    34 |     5   (0)| 00:00:01 |
|   2 |     C        |         |     1 |    34 |     5   (0)| 00:00:01 |
|   3 |  D           |         |     1 |    34 |     5   (0)| 00:00:01 |
|   4 | E            |         |     1 |    34 |     5   (0)| 00:00:01 |
-----------------------------------------------------------------------------------------`],
  ["header only, missing columns", "| Id | Operation |\n|  0 | SELECT STATEMENT |\n|  1 |  FULL |"],
  ["CRLF line endings", `${ORACLE_HEADER}\r\n|   0 | SELECT STATEMENT  |         |     1 |    34 |     5   (0)| 00:00:01 |\r\n`.replaceAll("\n", "\r\n")],
  ["non-numeric id cells", `${ORACLE_HEADER}
|   * | X |   | 1 | 2 | 3 | 4 |
|   0 |   |   | 1 | 2 | 3 | 4 |
|   1 | Y |   | 1 | 2 | 3 | 4 |`],
];

function oracleFixture() {
  return ORACLE_TEXTS.map(([name, text]) => {
    const r = tryCall(() => ex.parseOracleExplainText(text));
    return { name, text, ...(r.throws ? { throws: r.throws } : { databaseType: r.result.databaseType, raw: r.result.raw, nodes: r.result.nodes, rawContent: rawContentOf(r.result) }) };
  });
}

function sqlserverResultFixture() {
  const xml = showplan('<StmtSimple><QueryPlan><RelOp NodeId="0" PhysicalOp="Top" /></QueryPlan></StmtSimple>');
  const lists = [
    ["empty list", []],
    ["error row", [queryResult(["Error"], [["Invalid object name 'missing_table'"]], { execution_error: true })]],
    ["error flag, no rows", [queryResult(["Error"], [], { execution_error: true })]],
    ["error flag false", [queryResult(["Error"], [["valid query value"]], { execution_error: false })]],
    ["success Error column", [queryResult(["Error"], [["valid query value"]])]],
    ["plan result", [queryResult(["XML"], [[xml]])]],
    ["plan after a non-plan result", [queryResult(["a"], [["x"]]), queryResult(["XML"], [["pre", xml]])]],
    ["error wins over plan", [queryResult(["XML"], [[xml]]), queryResult(["Error"], [["boom"]], { execution_error: true })]],
    ["error row with null", [queryResult(["Error"], [[null]], { execution_error: true })]],
    ["error row with number", [queryResult(["Error"], [[208]], { execution_error: true })]],
    ["XML without ShowPlanXML", [queryResult(["XML"], [["<Root><RelOp /></Root>"]])]],
    ["non-string cell", [queryResult(["XML"], [[1, null, true]])]],
  ];
  return lists.map(([name, results]) => ({ name, results, ...tryCall(() => ex.sqlServerExplainResult(results)) }));
}

const COMPAT = [
  ["ADB message (TEXT offered)", "Invalid explain option. Valid options are: [JSON, TEXT, DOT]", "EXPLAIN FORMAT=JSON SELECT 1"],
  ["Valid options without TEXT", "ERROR: invalid explain option, valid options are: [JSON, TRADITIONAL]", "EXPLAIN FORMAT=JSON SELECT 1"],
  ["quoted options", "Invalid EXPLAIN option; Valid options are: ['json', \"text\", `tree`]", "EXPLAIN FORMAT=JSON SELECT 1"],
  ["no Valid options", "Invalid explain option", "EXPLAIN FORMAT=JSON SELECT 1"],
  ["different error", "Unknown column 'x' in 'field list'", "EXPLAIN FORMAT=JSON SELECT x FROM t"],
  ["FORMAT=TRADITIONAL", "invalid explain option. Valid options are: [TEXT, JSON]", "EXPLAIN FORMAT=TRADITIONAL SELECT 1"],
  ["lowercase format", "Invalid explain option. Valid options are: [TREE]", "explain format = json select 1"],
  ["no format prefix", "Invalid explain option. Valid options are: [JSON, TEXT]", "EXPLAIN SELECT 1"],
  ["no format prefix, no JSON", "Invalid explain option. Valid options are: [TEXT]", "EXPLAIN SELECT 1"],
  ["empty options list", "Invalid explain option. Valid options are: [ , ]", "EXPLAIN FORMAT=JSON SELECT 1"],
  ["extra spaces", "invalid   explain\toption. valid  options  are  :  [ text ,json ]", "EXPLAIN   FORMAT  =  JSON   SELECT 1"],
  ["multi-line sql", "Invalid explain option. Valid options are: [JSON]", "EXPLAIN FORMAT=JSON\nSELECT *\nFROM t"],
  ["format only, no trailing space", "Invalid explain option. Valid options are: [JSON]", "EXPLAIN FORMAT=JSON"],
  ["empty message", "", "EXPLAIN FORMAT=JSON SELECT 1"],
];

function mysqlCompatFixture() {
  return COMPAT.map(([name, message, sql]) => ({ name, message, sql, hint: plain(mec.mysqlExplainCompatibilityHint(message, sql)) }));
}

// ---------------------------------------------------------------------------------------------
// canvas
// ---------------------------------------------------------------------------------------------
const ENGINE_OPERATORS = [
  "Seq Scan", "Parallel Seq Scan", "Index Scan", "Index Only Scan", "Bitmap Heap Scan", "Bitmap Index Scan", "Nested Loop", "Hash Join", "Merge Join", "Hash", "Sort", "Incremental Sort", "Aggregate", "HashAggregate", "GroupAggregate", "Gather", "Gather Merge", "Limit", "Result", "Append", "Merge Append", "Materialize", "CTE Scan", "Subquery Scan", "ModifyTable", "Insert", "Update", "Delete", "Merge", "WindowAgg", "Unique", "SetOp",
  "query_block", "table", "ALL", "index", "range", "ref", "eq_ref", "const", "system", "ref_or_null", "index_merge", "fulltext", "unique_subquery", "operation", "ordering_operation", "grouping_operation", "duplicates_removal", "union_result", "materialized_from_subquery", "filesort", "Using temporary",
  "SELECT STATEMENT", "TABLE ACCESS FULL", "TABLE ACCESS BY INDEX ROWID", "TABLE ACCESS BY INDEX ROWID BATCHED", "TABLE ACCESS STORAGE FULL", "INDEX RANGE SCAN", "INDEX UNIQUE SCAN", "INDEX FULL SCAN", "INDEX FAST FULL SCAN", "NESTED LOOPS", "HASH JOIN", "SORT ORDER BY", "SORT AGGREGATE", "HASH GROUP BY", "PX SEND QC (RANDOM)", "PX RECEIVE", "PX BLOCK ITERATOR", "VIEW", "MERGE JOIN CARTESIAN", "TEMP TABLE TRANSFORMATION", "LOAD TABLE CONVENTIONAL", "UPDATE STATEMENT", "DELETE STATEMENT", "INSERT STATEMENT", "MERGE STATEMENT", "COUNT STOPKEY", "FILTER",
  "Clustered Index Scan", "Clustered Index Seek", "Index Seek", "Key Lookup", "RID Lookup", "Table Scan", "Hash Match", "Stream Aggregate", "Parallelism", "Compute Scalar", "Table Spool", "Index Spool", "Table Insert", "Clustered Index Update", "Clustered Index Delete", "Clustered Index Insert", "Clustered Index Merge", "Top", "Filter", "Constant Scan", "Segment", "Sequence Project", "Nested Loops", "Merge Join", "Table Merge",
  "NSET2", "PRJT2", "CSCN2", "SSEK2", "CSEK2", "BMSK2", "HASH2", "HAGR2", "SAGR2", "FLT2", "NEST LOOP",
  "Cartesian Product", "Distribute", "Exchange", "Repartition Streams", "Worktable", "Temp Table", "Spool", "Row Lookup", "Heap Lookup", "dml", "Bulk DML", "Sorted Merge", "  Seq Scan  ", "SEQ SCAN", "", " ", "unknown thing",
];

const NUMBER_INPUTS = ["12.34", "1,234", "42000", "0.29..1830.12", "1200K", "96M", "4032K", "5842 (1)", "1G", "2T", "3k", "0.5m", "  7  ", "+5", "-5", "-.5", ".5", "5.", "1e3", "1,2,3", "1,234,567.89", "1.5K", "1K2", "1 K", "1Kb", "1 Mx", "..", "1..", "..5", "0.1..", "a..5", "7..b", "N/A", "Good Enough Plan Found", "", "   ", "00:00:01", "∞", "1_000", "٣", "1 K", "12abc", "1,", ",1", ",,1", "- 5", "9007199254740993", "1e400", "0", "-0"];

const DETAIL_LISTS = [
  [], ["Sort: a"], ["Sort: a", "Actual Rows: 83,911"], ["Actual Rows: 5", "Actual Rows: 9"], ["Actual Rows: 5", "Actual Rows Per Execution: 2"], ["Actual Rows Per Execution: 2", "Actual Rows: 9"], ["actual rows: 7"], ["ACTUAL ROWS PER EXECUTION: 8"], ["Actual Rows: 1.5K"], ["Actual Rows: abc"], ["Actual Rows: abc", "Actual Rows: 6"], ["Actual Rows:"], ["Actual Rows:4"], ["Actual Rows Per Execution: x", "Actual Rows: 3"], ["Not Actual Rows: 12"], ["Actual Rows: 96M"], ["Actual Rows: 0"], ["Actual Rows: -3"],
];

const SHARES = [undefined, 0, 0.049999, 0.05, 0.0500001, 0.2, 0.20000001, 0.21, 0.999, 1, -0.1, 1.5, 0.0049, 0.0051, 0.0549, 0.0551, 0.1234, 0.9999, 0.00049, 0.12345, 0.15, 0.25, 0.35, 0.45, 0.55, 0.65, 0.075, 0.125, 0.995];
const ROWS = [undefined, Number.NaN, Infinity, -Infinity, 0, 1, 9, 10, 99, 999, 1000, 12345, 1e6, 1e7, 1e9, 1e12, 1e15, 1e20, -5, 0.5, 0.05, 0.2, 1450, 1_049_999, 999.5, 999.4, 1049.99, 1050, 1_049_999.5, 950, 1_000_000, 1234.5, 9999.95, 99_999.5, 999_999, 999_999.5, 1_500_000, 2.5, 3.5, -2.5, -999.5, -1450, 1e300];

function layoutRecord(roots) {
  const layout = pc.buildPlanCanvas(roots);
  const index = new Map(layout.nodes.map((n, i) => [n, i]));
  return {
    nodes: layout.nodes.map((n) => ({ id: n.node.id, category: n.category, x: n.x, y: n.y, costShare: n.costShare, rows: n.rows, actualRows: n.actualRows })),
    edges: layout.edges.map((e) => ({ from: index.get(e.from), to: index.get(e.to), rows: e.rows })),
    width: layout.width,
    height: layout.height,
  };
}

const planNode = (node) => ({ title: node.nodeType, details: [], children: [], ...node });

function canvasFixture(parseRecords, oracleCases) {
  const plans = [{ name: "empty", roots: [] }];
  for (const r of parseRecords) if (r.nodes?.length) plans.push({ name: r.name, roots: r.nodes });
  for (const o of oracleCases) if (o.nodes?.length) plans.push({ name: `oracle: ${o.name}`, roots: o.nodes });
  plans.push(
    { name: "synthetic clamp", roots: [planNode({ id: "0", nodeType: "Limit", cost: "10", children: [planNode({ id: "0.0", nodeType: "Seq Scan", cost: "40" })] })] },
    { name: "synthetic costless", roots: [planNode({ id: "0", nodeType: "Plan", children: [planNode({ id: "0.0", nodeType: "Plan" })] })] },
    { name: "synthetic two roots", roots: [planNode({ id: "0", nodeType: "Limit" }), planNode({ id: "1", nodeType: "Limit", rows: "1,234", cost: "5.5" })] },
    { name: "synthetic ranges and suffixes", roots: [planNode({ id: "a", nodeType: "Sort", cost: "24000.00..24102.11", rows: "1200K", details: ["Actual Rows: 96M"], children: [planNode({ id: "b", nodeType: "Hash Join", cost: "0.29..23800.00", rows: "0", details: ["Actual Rows Per Execution: 3"] }), planNode({ id: "c", nodeType: "Seq Scan", cost: "N/A", rows: "x" })] })] },
    { name: "synthetic all-zero costs", roots: [planNode({ id: "a", nodeType: "A", cost: "0", children: [planNode({ id: "b", nodeType: "B", cost: "0" })] })] },
  );

  const script = sfcScript("components/explain/ExplainPlanDiagram.vue");
  const costPercentDecl = sfcDeclaration(script, "costPercent", "ExplainPlanDiagram.vue");
  const rowMismatchDecl = sfcDeclaration(script, "rowMismatch", "ExplainPlanDiagram.vue");
  const costPercent = evalSfcDeclaration(costPercentDecl, "costPercent", {}, "ExplainPlanDiagram.vue");
  const rowMismatch = evalSfcDeclaration(rowMismatchDecl, "rowMismatch", {}, "ExplainPlanDiagram.vue");
  const viewerScript = sfcScript("components/explain/ExplainPlanViewer.vue");
  const tableCellDecl = sfcDeclaration(viewerScript, "tableCellText", "ExplainPlanViewer.vue");
  const tableCellText = evalSfcDeclaration(tableCellDecl, "tableCellText", {}, "ExplainPlanViewer.vue");

  const mismatchPairs = [];
  const rowVals = [undefined, 0, 1, 5, 10, 100, 1000, 42000, 84000, 1.5, 0.1, 3];
  for (const rows of rowVals) for (const actualRows of rowVals) mismatchPairs.push({ rows, actualRows });
  for (const [rows, actualRows] of [[100, 200], [100, 199.9], [100, 50], [100, 50.1], [3, 1], [3, 7], [1000, 1234], [7, 3], [1, 0.05], [10, 1049]]) mismatchPairs.push({ rows, actualRows });

  return {
    categorize: ENGINE_OPERATORS.map((nodeType) => ({ nodeType, category: pc.categorizePlanNode(nodeType) })),
    parsePlanNumber: [...NUMBER_INPUTS, undefined].map((value) => ({ value: value ?? null, result: plain(pc.parsePlanNumber(value)) })),
    extractActualRows: DETAIL_LISTS.map((details) => ({ details, result: plain(pc.extractActualRows(planNode({ id: "0", nodeType: "X", details }))) })),
    buildPlanCanvas: plans.map(({ name, roots }) => ({ name, roots, layout: plain(layoutRecord(roots)) })),
    heatLevel: SHARES.map((share) => ({ share: plain(share), level: pc.heatLevel(share) })),
    edgeStrokeWidth: ROWS.map((rows) => ({ rows: plain(rows), width: plain(pc.edgeStrokeWidth(rows)) })),
    formatPlanRows: ROWS.map((rows) => ({ rows: plain(rows), text: pc.formatPlanRows(rows) })),
    costPercent: SHARES.map((share) => ({ share: plain(share), text: costPercent(share) })),
    rowMismatch: mismatchPairs.map(({ rows, actualRows }) => ({ rows: rows ?? null, actualRows: actualRows ?? null, label: rowMismatch({ rows, actualRows }) ?? null })),
    tableCellText: [null, undefined, "", "x", 0, 1.5, 18000.0, true, false, "NULL", { a: 1 }, [1, null, "b"]].map((value) => ({ value: plain(value), isUndefined: value === undefined, text: tableCellText(value) })),
    constants: { nodeW: pc.PLAN_CANVAS_NODE_W, nodeH: pc.PLAN_CANVAS_NODE_H, gapX: pc.PLAN_CANVAS_GAP_X, gapY: pc.PLAN_CANVAS_GAP_Y, pad: pc.PLAN_CANVAS_PAD },
    sourceHashes: { "ExplainPlanDiagram.vue#costPercent": sha256(costPercentDecl), "ExplainPlanDiagram.vue#rowMismatch": sha256(rowMismatchDecl), "ExplainPlanViewer.vue#tableCellText": sha256(tableCellDecl) },
  };
}

// ---------------------------------------------------------------------------------------------

function flattenFixture(parseRecords) {
  // Pre-order ids of flattenExplainPlanNodes over every parsed plan (the viewer's flatRows depth is the id's
  // dotted depth only for Postgres/MySQL, so depths are recomputed from the tree, EPV:37-45).
  const out = [];
  for (const r of parseRecords) {
    if (!r.nodes?.length) continue;
    const flat = ex.flattenExplainPlanNodes(r.nodes).map((n) => n.id);
    const rows = [];
    const visit = (node, depth) => {
      rows.push({ id: node.id, depth });
      node.children.forEach((c) => visit(c, depth + 1));
    };
    r.nodes.forEach((n) => visit(n, 0));
    out.push({ name: r.name, flat, rows });
  }
  return out;
}

export async function buildFixture() {
  const harvested = await runSpecs(SPECS);
  const parse = parseFixture(harvested);
  const oracle = oracleFixture();
  const script = (path) => sha256(readFileSync(join(SRC, path), "utf8"));
  return {
    generatedBy: SCRIPT,
    parse,
    oracle,
    sqlserverResult: sqlserverResultFixture(),
    mysqlCompat: mysqlCompatFixture(),
    flatten: flattenFixture([...parse, ...oracle.map((o) => ({ name: `oracle: ${o.name}`, nodes: o.nodes }))]),
    canvas: canvasFixture(parse, oracle),
    sourceHashes: {
      "lib/diagram/explainPlan.ts": script("lib/diagram/explainPlan.ts"),
      "lib/diagram/planCanvas.ts": script("lib/diagram/planCanvas.ts"),
      "lib/diagram/mysqlExplainCompatibility.ts": script("lib/diagram/mysqlExplainCompatibility.ts"),
      "ExplainPlanViewer.vue#rawContent": sha256(viewerSnippet("const rawContent = computed", "});")),
      "ExplainPlanViewer.vue#flatRows": sha256(viewerSnippet("const flatRows = computed", "});")),
    },
    harvest: harvested,
  };
}

/** Verbatim text of a `computed` block in ExplainPlanViewer.vue (hashed: a change forces a re-read of `rawContentOf` / `flatRows`). */
function viewerSnippet(start, end) {
  const script = sfcScript("components/explain/ExplainPlanViewer.vue");
  const from = script.indexOf(start);
  const to = script.indexOf(end, from);
  if (from < 0 || to < 0) throw new Error(`ExplainPlanViewer.vue: ${start} moved`);
  return script.slice(from, to + end.length);
}

const isMain = process.argv[1] && process.argv[1].endsWith("explain-parity.mjs");
if (isMain) writeOrCheck(OUTPUT, await buildFixture(), SCRIPT);
