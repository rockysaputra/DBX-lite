//! Oracle `DBMS_XPLAN` text and SQL Server ShowPlan XML parsers (plan P4.1 Task 3). The fixture replays
//! compare against what the Vue parsers recorded in `tests/fixtures/explain-parity.json`; the other tests
//! state the cases of `oracleExplainPlan.spec.ts`, `sqlserverExplainPlan.spec.ts` and
//! `sqlserverActualPlan.spec.ts` directly.

use dbx_core::query::ExecuteMultiResult;
use dbx_core::types::QueryResult;
use dbx_gpui::explain::model::{ExplainDbType, ExplainPlanNode};
use dbx_gpui::explain::oracle::parse_oracle_explain_text;
use dbx_gpui::explain::parse::flatten_explain_plan_nodes;
use dbx_gpui::explain::sqlserver::{
    first_showplan_xml, parse_sql_server_explain, sql_server_explain_result, SqlServerExplainOutcome,
};
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/explain-parity.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture is JSON")
}

fn s(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

fn result_of(value: &Value) -> QueryResult {
    serde_json::from_value(value.clone()).expect("query result")
}

/// The failed-batch flag is not a `QueryResult` field; the fixture records it beside the result.
fn multi(value: &Value) -> ExecuteMultiResult {
    ExecuteMultiResult {
        result: result_of(value),
        large_value_cells: Vec::new(),
        execution_error: value.get("execution_error").and_then(Value::as_bool).unwrap_or(false),
        statement_index: None,
        error: None,
        server_message: false,
        manual_transaction_proven_read_only: false,
        manual_transaction_no_statement: false,
    }
}

fn xml_result(xml: &str) -> QueryResult {
    result_of(
        &json!({"columns": ["Microsoft SQL Server 2005 XML Showplan"], "rows": [[xml]], "affected_rows": 0, "execution_time_ms": 1}),
    )
}

fn showplan(body: &str) -> String {
    format!(
        r#"<ShowPlanXML xmlns="http://schemas.microsoft.com/sqlserver/2004/07/showplan"><BatchSequence><Batch><Statements><StmtSimple><QueryPlan>{body}</QueryPlan></StmtSimple></Statements></Batch></BatchSequence></ShowPlanXML>"#
    )
}

fn sql_server(xml: &str) -> Vec<ExplainPlanNode> {
    parse_sql_server_explain(&xml_result(xml)).expect("plan parses").nodes
}

fn flat(nodes: &[ExplainPlanNode]) -> Vec<&ExplainPlanNode> {
    flatten_explain_plan_nodes(nodes)
}

fn node<'a>(nodes: &'a [ExplainPlanNode], id: &str) -> &'a ExplainPlanNode {
    flat(nodes).into_iter().find(|n| n.id == id).unwrap_or_else(|| panic!("no node {id}"))
}

#[test]
fn oracle_cases_replay_fixture() {
    let fixture = fixture();
    let cases = fixture["oracle"].as_array().unwrap();
    assert!(cases.len() >= 9);
    for case in cases {
        let name = s(&case["name"]);
        assert!(case.get("throws").is_none(), "{name}: Vue threw");
        let plan = parse_oracle_explain_text(s(&case["text"]));
        let expected: Vec<ExplainPlanNode> =
            serde_json::from_value(case["nodes"].clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(plan.db_type, ExplainDbType::Oracle, "{name}");
        assert_eq!(plan.nodes, expected, "{name}: nodes");
        assert_eq!(plan.raw, Value::String(s(&case["raw"]).to_string()), "{name}: raw");
        assert_eq!(plan.raw_content(), s(&case["rawContent"]), "{name}: rawContent");
        // The flatten records of Oracle cases are named `oracle: <name>`.
        if let Some(record) =
            fixture["flatten"].as_array().unwrap().iter().find(|r| s(&r["name"]) == format!("oracle: {name}"))
        {
            let ids: Vec<&str> = flat(&plan.nodes).iter().map(|n| n.id.as_str()).collect();
            let want: Vec<&str> = record["flat"].as_array().unwrap().iter().map(s).collect();
            assert_eq!(ids, want, "{name}: flatten");
        }
    }
}

#[test]
fn sqlserver_cases_replay_fixture() {
    let fixture = fixture();
    let mut ok = 0;
    let mut failed = 0;
    for case in fixture["parse"].as_array().unwrap() {
        if s(&case["databaseType"]) != "sqlserver" {
            continue;
        }
        let name = s(&case["name"]);
        let got = parse_sql_server_explain(&result_of(&case["result"]));
        match case["error"].as_str() {
            Some(message) => {
                assert_eq!(got.err().as_deref(), Some(message), "{name}: error");
                failed += 1;
            }
            None => {
                let plan = got.unwrap_or_else(|e| panic!("{name}: {e}"));
                let expected: Vec<ExplainPlanNode> =
                    serde_json::from_value(case["nodes"].clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!(plan.db_type, ExplainDbType::Sqlserver, "{name}");
                assert_eq!(plan.nodes, expected, "{name}: nodes");
                assert_eq!(plan.raw_content(), s(&case["rawContent"]), "{name}: rawContent");
                ok += 1;
            }
        }
    }
    // 5 hand plans, 3 hand rejections and the spec inputs (the actual-plan spec alone calls 23 times).
    assert!(ok >= 25, "only {ok} plans replayed");
    assert!(failed >= 6, "only {failed} rejections replayed");
}

#[test]
fn sqlserver_result_cases_replay_fixture() {
    let fixture = fixture();
    let cases = fixture["sqlserverResult"].as_array().unwrap();
    assert!(cases.len() >= 10);
    for case in cases {
        let name = s(&case["name"]);
        let results: Vec<ExecuteMultiResult> = case["results"].as_array().unwrap().iter().map(multi).collect();
        let got = sql_server_explain_result(&results);
        match case["result"]["error"].as_str() {
            Some(message) => assert_eq!(got, SqlServerExplainOutcome::Error(message.to_string()), "{name}"),
            None => {
                let SqlServerExplainOutcome::Plan(at) = got else { panic!("{name}: expected a plan, got {got:?}") };
                let expected = result_of(&case["result"]["result"]);
                assert_eq!(results[at].result.rows, expected.rows, "{name}: picked the wrong result");
                assert!(first_showplan_xml(&results[at].result).is_some(), "{name}");
            }
        }
    }
}

#[test]
fn success_error_column_not_failure() {
    // sqlserverExplainPlan.spec.ts:68: a successful result with a column named Error is not the failure.
    let ok = multi(
        &json!({"columns": ["Error"], "rows": [["valid query value"]], "affected_rows": 0, "execution_time_ms": 1}),
    );
    assert!(!ok.execution_error);
    assert_eq!(
        sql_server_explain_result(&[ok]),
        SqlServerExplainOutcome::Error("SQL Server did not return ShowPlan XML".into())
    );

    let failed = multi(
        &json!({"columns": ["Error"], "rows": [["Invalid object name 'missing_table'"]], "affected_rows": 0, "execution_time_ms": 1, "execution_error": true}),
    );
    assert!(failed.execution_error);
    assert_eq!(
        sql_server_explain_result(&[failed]),
        SqlServerExplainOutcome::Error("Invalid object name 'missing_table'".into())
    );
}

#[test]
fn sqlserver_rejections_use_vue_messages() {
    let err = |xml: &str| parse_sql_server_explain(&xml_result(xml)).unwrap_err();
    // sqlserverExplainPlan.spec.ts:74-97.
    assert_eq!(err("<ShowPlanXML><RelOp></ShowPlanXML>"), "Invalid SQL Server ShowPlan XML");
    assert_eq!(err("<ShowPlanXML><RelOp>"), "Invalid SQL Server ShowPlan XML");
    assert_eq!(err("<Root><RelOp /></Root>"), "SQL Server did not return ShowPlan XML");
    assert_eq!(
        err(
            r#"<ShowPlanXML xmlns="http://schemas.microsoft.com/sqlserver/2004/07/showplan"><BatchSequence /></ShowPlanXML>"#
        ),
        "SQL Server ShowPlan XML contains no RelOp nodes"
    );
    // A document that mentions `<ShowPlanXML` but is rooted elsewhere.
    assert_eq!(
        err("<Wrapper><ShowPlanXML><RelOp /></ShowPlanXML></Wrapper>"),
        "Invalid SQL Server ShowPlan XML root element"
    );
    // No cell at all.
    let empty = result_of(&json!({"columns": ["x"], "rows": [], "affected_rows": 0, "execution_time_ms": 1}));
    assert_eq!(parse_sql_server_explain(&empty).unwrap_err(), "SQL Server did not return ShowPlan XML");
}

#[test]
fn relop_region_does_not_descend_into_child_relops() {
    let xml = showplan(
        r#"<RelOp NodeId="0" PhysicalOp="Nested Loops" LogicalOp="Inner Join">
             <NestedLoops>
               <RelOp NodeId="1" PhysicalOp="Index Seek" LogicalOp="Index Seek">
                 <IndexScan><Object Schema="[dbo]" Table="[orders]" Index="[ix]" /></IndexScan>
                 <Predicate><ScalarOperator ScalarString="[o].[id]=1" /></Predicate>
               </RelOp>
             </NestedLoops>
           </RelOp>"#,
    );
    let nodes = sql_server(&xml);
    assert_eq!(nodes.len(), 1);
    let parent = &nodes[0];
    // The child's Object and ScalarOperator never reach the parent.
    assert_eq!(parent.relation, None);
    assert_eq!(parent.index, None);
    assert_eq!(parent.title, "Nested Loops");
    assert!(parent.details.iter().all(|d| !d.starts_with("Expression")), "{:?}", parent.details);
    // Logical differs from physical: Vue reports it.
    assert_eq!(parent.details, ["Logical: Inner Join"]);
    let child = &parent.children[0];
    assert_eq!(child.relation.as_deref(), Some("dbo.orders"));
    assert_eq!(child.index.as_deref(), Some("ix"));
    assert_eq!(child.title, "Index Seek on dbo.orders");
    assert_eq!(child.details, ["Expression: [o].[id]=1"]);
}

#[test]
fn expressions_dedupe_and_keep_first_three() {
    let scalar = |text: &str| format!(r#"<ScalarOperator ScalarString=" {text} " />"#);
    let body = format!(
        r#"<RelOp NodeId="5" PhysicalOp="Filter"><Filter>{}{}{}{}{}</Filter></RelOp>"#,
        scalar("a=1"),
        scalar("b=2"),
        scalar("a=1"),
        scalar("c=3"),
        scalar("d=4")
    );
    let nodes = sql_server(&showplan(&body));
    assert_eq!(nodes[0].details, ["Expression: a=1", "Expression: b=2", "Expression: c=3"]);
}

#[test]
fn identifier_brackets_unescaped() {
    let xml = showplan(
        r#"<RelOp NodeId="2" PhysicalOp="Table Scan"><TableScan><Object Schema="[my]]s]" Table="[a]]b]" Index="plain" /></TableScan></RelOp>"#,
    );
    let nodes = sql_server(&xml);
    assert_eq!(nodes[0].relation.as_deref(), Some("my]s.a]b"));
    assert_eq!(nodes[0].index.as_deref(), Some("plain"));
    assert_eq!(nodes[0].title, "Table Scan on my]s.a]b");
    // A table without a schema; a missing NodeId falls back to "0".
    let xml = showplan(r#"<RelOp PhysicalOp="Table Scan"><Object Table="t" /></RelOp>"#);
    let nodes = sql_server(&xml);
    assert_eq!(nodes[0].relation.as_deref(), Some("t"));
    assert_eq!(nodes[0].id, "0");
}

const PARALLEL_PLAN: &str = r#"
  <RelOp NodeId="0" PhysicalOp="Parallelism" LogicalOp="Gather Streams" EstimateRows="1000" EstimatedTotalSubtreeCost="1.24" AvgRowSize="24">
    <RunTimeInformation>
      <RunTimeCountersPerThread Thread="1" ActualRows="400" ActualExecutions="1" ActualElapsedms="118" ActualCPUms="40" />
      <RunTimeCountersPerThread Thread="2" ActualRows="350" ActualExecutions="1" ActualElapsedms="121" ActualCPUms="38" />
      <RunTimeCountersPerThread Thread="3" ActualRows="250" ActualExecutions="1" ActualElapsedms="119" ActualCPUms="36" />
    </RunTimeInformation>
    <Parallelism>
      <RelOp NodeId="3" PhysicalOp="Index Seek" LogicalOp="Index Seek" EstimateRows="10" EstimatedRowsRead="12" EstimatedTotalSubtreeCost="0.85" AvgRowSize="20">
        <RunTimeInformation>
          <RunTimeCountersPerThread Thread="1" ActualRows="400" ActualExecutions="40" ActualElapsedms="95" ActualCPUms="24" />
          <RunTimeCountersPerThread Thread="2" ActualRows="350" ActualExecutions="35" ActualElapsedms="97" ActualCPUms="22" />
          <RunTimeCountersPerThread Thread="3" ActualRows="250" ActualExecutions="25" ActualElapsedms="93" ActualCPUms="20" />
        </RunTimeInformation>
        <IndexScan><Object Schema="[dbo]" Table="[orders]" Index="[ix_orders_customer]" /></IndexScan>
      </RelOp>
    </Parallelism>
  </RelOp>"#;

#[test]
fn runtime_counters_parallel_not_divided() {
    // sqlserverActualPlan.spec.ts: one execution per worker thread is still one execution.
    let nodes = sql_server(&showplan(PARALLEL_PLAN));
    let gather = node(&nodes, "0");
    assert!(gather.details.contains(&"Actual Rows: 1000".to_string()), "{:?}", gather.details);
    assert!(gather.details.contains(&"Actual Threads: 3".to_string()));
    assert!(gather.details.contains(&"Actual Executions: 3".to_string()));
    assert!(gather.details.iter().all(|d| !d.starts_with("Actual Rows Per Execution")));
    // The slowest thread is the duration, CPU is summed.
    assert!(gather.details.contains(&"Actual Time: 121 ms".to_string()));
    assert!(gather.details.contains(&"Actual CPU: 114 ms".to_string()));
}

#[test]
fn runtime_counters_nested_loop_per_execution() {
    let nodes = sql_server(&showplan(PARALLEL_PLAN));
    let seek = node(&nodes, "3");
    assert_eq!((seek.relation.as_deref(), seek.index.as_deref()), (Some("dbo.orders"), Some("ix_orders_customer")));
    assert_eq!(
        (seek.rows.as_deref(), seek.cost.as_deref(), seek.width.as_deref()),
        (Some("10"), Some("0.85"), Some("20"))
    );
    for want in [
        "Estimated Rows Read: 12",
        "Actual Rows: 1000",
        "Actual Threads: 3",
        "Actual Executions: 100",
        "Actual Rows Per Execution: 10",
        "Actual Time: 97 ms",
        "Actual CPU: 66 ms",
    ] {
        assert!(seek.details.contains(&want.to_string()), "missing {want}: {:?}", seek.details);
    }
    // Detail order: estimates first, then the runtime block in Vue's order.
    let at = |label: &str| seek.details.iter().position(|d| d.starts_with(label)).unwrap();
    assert!(at("Estimated Rows Read") < at("Actual Rows:") && at("Actual Rows:") < at("Actual Threads"));
    assert!(at("Actual Executions") < at("Actual Rows Per Execution") && at("Actual Time") < at("Actual CPU"));

    // A serial single-execution operator stays on the plain measured total.
    let serial = showplan(
        r#"<RelOp NodeId="0" PhysicalOp="Clustered Index Scan"><RunTimeInformation>
             <RunTimeCountersPerThread Thread="0" ActualRows="1200" ActualExecutions="1" ActualElapsedms="14" ActualCPUms="12" />
           </RunTimeInformation></RelOp>"#,
    );
    let details = &sql_server(&serial)[0].details;
    assert_eq!(details, &["Actual Rows: 1200", "Actual Time: 14 ms", "Actual CPU: 12 ms"]);

    // A rows-per-execution figure rounds like `Number(x.toFixed(2))`.
    let uneven = showplan(
        r#"<RelOp NodeId="0" PhysicalOp="Index Seek"><RunTimeInformation>
             <RunTimeCountersPerThread Thread="0" ActualRows="10" ActualExecutions="3" />
           </RunTimeInformation></RelOp>"#,
    );
    let details = &sql_server(&uneven)[0].details;
    assert_eq!(details, &["Actual Rows: 10", "Actual Executions: 3", "Actual Rows Per Execution: 3.33"]);
}

#[test]
fn estimated_plan_has_no_actual_details() {
    let estimated =
        PARALLEL_PLAN
            .split("<RunTimeInformation>")
            .enumerate()
            .map(|(i, part)| {
                if i == 0 {
                    part.to_string()
                } else {
                    part.split_once("</RunTimeInformation>").unwrap().1.to_string()
                }
            })
            .collect::<String>();
    assert!(!estimated.contains("RunTime"));
    let nodes = sql_server(&showplan(&estimated));
    assert_eq!(flat(&nodes).len(), 2);
    for n in flat(&nodes) {
        assert!(n.details.iter().all(|d| !d.starts_with("Actual")), "{}: {:?}", n.id, n.details);
    }
}

#[test]
fn oracle_predicate_continuation_lines() {
    // oracleExplainPlan.spec.ts: a wrapped predicate joins with a space, `access(`/`filter(` start a new one.
    let text = "\
Plan hash value: 1

---------------------------------------------------------------
| Id  | Operation          | Name | Rows  | Bytes | Cost (%CPU)| Time     |
---------------------------------------------------------------
|   0 | SELECT STATEMENT   |      |     1 |    10 |     2   (0)| 00:00:01 |
|*  1 |  TABLE ACCESS FULL | T    |     1 |    10 |     2   (0)| 00:00:01 |
---------------------------------------------------------------

Predicate Information (identified by operation id):
---------------------------------------------------

   1 - filter(\"A\"=1 AND
              \"B\"=2)
       access(\"C\"=3)

Note
-----
   2 - ignored(\"Z\")
";
    let plan = parse_oracle_explain_text(text);
    assert_eq!(plan.nodes.len(), 1);
    let root = &plan.nodes[0];
    assert_eq!((root.id.as_str(), root.title.as_str()), ("0", "SELECT STATEMENT"));
    assert_eq!(root.relation, None);
    let child = &root.children[0];
    assert_eq!(child.id, "1");
    assert_eq!(child.title, "TABLE ACCESS FULL on T");
    assert_eq!(child.relation.as_deref(), Some("T"));
    assert_eq!((child.cost.as_deref(), child.rows.as_deref()), (Some("2   (0)"), Some("1")));
    assert_eq!(
        child.details,
        ["Bytes: 10", "Time: 00:00:01", "Predicate: filter(\"A\"=1 AND \"B\"=2)", "Predicate: access(\"C\"=3)"]
    );
}

#[test]
fn oracle_no_header_keeps_raw() {
    // oracleExplainPlan.spec.ts:54.
    let plan = parse_oracle_explain_text("no plan table here\n| Id | Name |");
    assert!(plan.nodes.is_empty());
    assert_eq!(plan.raw, Value::String("no plan table here\n| Id | Name |".into()));
    assert_eq!(plan.raw_content(), "no plan table here\n| Id | Name |");
    assert_eq!(plan.db_type, ExplainDbType::Oracle);
}

#[test]
fn oracle_index_rows_use_index_field() {
    let text = "| Id  | Operation                    | Name  | Rows |
| 0   | SELECT STATEMENT             |       |    1 |
| 1   |  TABLE ACCESS BY INDEX ROWID | USERS |    1 |
| 2   |   INDEX RANGE SCAN           | I_U   |    1 |
";
    let plan = parse_oracle_explain_text(text);
    let table = &plan.nodes[0].children[0];
    assert_eq!((table.relation.as_deref(), table.index.as_deref()), (Some("USERS"), None));
    let index = &table.children[0];
    assert_eq!((index.relation.as_deref(), index.index.as_deref()), (None, Some("I_U")));
    assert_eq!(index.title, "INDEX RANGE SCAN on I_U");
    assert_eq!(index.node_type, "INDEX RANGE SCAN");
}
