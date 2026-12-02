//! P3.5 Task 4: the object source service (`object_source::service`), against Vue
//! `lib/table/objectSourceLoad.ts` ("OSL"), its spec ("OSLS"), `lib/table/objectSourceEditor.ts`
//! ("OSE"), its spec ("OSES"), `App.vue:1952-1989` and `ObjectSourceDialog.vue:145-187`.
//!
//! The loads run against a scripted backend, the saves against fake ports that record each call
//! in order when it is polled (a refused guard drops the calls unpolled). The real dbx-core
//! builders build the statements; the expected statements come from the same builder. The futures
//! run on `futures::executor::block_on`. The two GPUI gate tests (`read_only_locked_saves_nothing`,
//! `production_confirm_shows_object_source_source`) live in `object_source/service.rs`, next to the
//! crate-private guard test kit.

use std::cell::RefCell;
use std::rc::Rc;

use dbx_core::db::{ObjectSource, ObjectSourceKind};
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::object_source_sql::{build_executable_object_source_statements, EditableObjectSourceSqlInput};
use dbx_gpui::object_source::service::{
    format_save_error, load_editable_source, load_with_routine_fallback, resolve_edit_draft, routine_fallbacks,
    run_object_source_save, save_exec, save_object_source, source_is_editable, ObjectSourceBackend,
    ObjectSourceSavePorts, ObjectSourceTarget, SaveExec, SaveOutcome, SaveRequest, SourceOrigin,
};
use dbx_gpui::query::guarded::Guarded;
use futures::executor::block_on;
use futures::future::{self, LocalBoxFuture};
use futures::FutureExt as _;
use serde_json::json;

// ---------------------------------------------------------------- the scripted backend

/// Answers per requested kind (`Err` when unscripted) and records the kinds asked for.
#[derive(Default)]
struct FakeSourceBackend {
    answers: Vec<(ObjectSourceKind, Result<(String, Option<bool>), String>)>,
    calls: RefCell<Vec<ObjectSourceKind>>,
}

impl FakeSourceBackend {
    fn answer(mut self, kind: ObjectSourceKind, source: &str) -> Self {
        self.answers.push((kind, Ok((source.to_string(), None))));
        self
    }

    fn fail(mut self, kind: ObjectSourceKind, message: &str) -> Self {
        self.answers.push((kind, Err(message.to_string())));
        self
    }

    fn calls(&self) -> Vec<ObjectSourceKind> {
        self.calls.borrow().clone()
    }
}

impl ObjectSourceBackend for FakeSourceBackend {
    fn object_source(
        &self,
        t: &ObjectSourceTarget,
        kind: ObjectSourceKind,
    ) -> LocalBoxFuture<'static, Result<ObjectSource, String>> {
        self.calls.borrow_mut().push(kind.clone());
        let answer = self
            .answers
            .iter()
            .find(|(scripted, _)| *scripted == kind)
            .map(|(_, answer)| answer.clone())
            .unwrap_or_else(|| Err("no source".to_string()));
        let answer = answer.map(|(source, editable)| ObjectSource {
            name: t.name.clone(),
            object_type: kind,
            schema: t.schema.clone(),
            source,
            editable,
        });
        future::ready(answer).boxed_local()
    }
}

fn target(kind: ObjectSourceKind) -> ObjectSourceTarget {
    ObjectSourceTarget {
        connection_id: "c1".into(),
        database: "ORCL".into(),
        catalog: None,
        schema: Some("APP".into()),
        name: "P1".into(),
        object_type: kind,
        signature: None,
        relation_name: None,
    }
}

// ---------------------------------------------------------------- the fake ports

#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    Guard(String),
    Statement(String),
    Transaction(Vec<String>),
}

/// Records the guard and each call (when polled); `refuse` scripts the guard's `Refuse`, `fail_on`
/// fails the statement with that text.
#[derive(Default)]
struct FakePorts {
    calls: Rc<RefCell<Vec<Call>>>,
    refuse: bool,
    fail_on: Option<String>,
}

impl FakePorts {
    fn calls(&self) -> Vec<Call> {
        self.calls.borrow().clone()
    }

    fn executed(&self) -> Vec<Call> {
        self.calls().into_iter().filter(|call| !matches!(call, Call::Guard(_))).collect()
    }

    fn guards(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Guard(sql) => Some(sql),
                _ => None,
            })
            .collect()
    }
}

impl ObjectSourceSavePorts for FakePorts {
    fn run_guarded(
        &mut self,
        review_sql: String,
        execute: LocalBoxFuture<'static, Result<(), String>>,
    ) -> LocalBoxFuture<'static, Guarded<()>> {
        self.calls.borrow_mut().push(Call::Guard(review_sql));
        if self.refuse {
            return future::ready(Guarded::Cancelled).boxed_local();
        }
        async move {
            match execute.await {
                Ok(()) => Guarded::Done(()),
                Err(message) => Guarded::Failed(message),
            }
        }
        .boxed_local()
    }

    fn execute_statement(&self, sql: String) -> LocalBoxFuture<'static, Result<(), String>> {
        let (calls, fail_on) = (self.calls.clone(), self.fail_on.clone());
        async move {
            calls.borrow_mut().push(Call::Statement(sql.clone()));
            if fail_on.as_deref() == Some(sql.as_str()) {
                Err(format!("failed: {sql}"))
            } else {
                Ok(())
            }
        }
        .boxed_local()
    }

    fn execute_in_transaction(&self, statements: Vec<String>) -> LocalBoxFuture<'static, Result<(), String>> {
        let calls = self.calls.clone();
        async move {
            calls.borrow_mut().push(Call::Transaction(statements));
            Ok(())
        }
        .boxed_local()
    }
}

fn config(db_type: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "conn-1", "name": "Conn", "db_type": db_type, "host": "db.example.com", "port": 1, "username": "root",
        "password": "",
    }))
    .expect("config deserializes")
}

fn save_request(config: ConnectionConfig, kind: ObjectSourceKind, name: &str, source: &str) -> SaveRequest {
    SaveRequest {
        config,
        database: "app".into(),
        catalog: None,
        build_schema: "app".into(),
        exec_schema: Some("app".into()),
        name: name.into(),
        object_type: kind,
        source: source.into(),
    }
}

/// What dbx-core builds for `request` under `db` (the expected statements).
fn built(db: DatabaseType, request: &SaveRequest) -> Vec<String> {
    build_executable_object_source_statements(EditableObjectSourceSqlInput {
        database_type: db,
        object_type: request.object_type.clone(),
        schema: Some(request.build_schema.clone()),
        name: request.name.clone(),
        source: request.source.clone(),
    })
    .expect("the builder succeeds")
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

// ---------------------------------------------------------------- loading (OSL, OSLS)

/// `OSLS:10`.
#[test]
fn primary_source_wins() {
    let backend = FakeSourceBackend::default().answer(ObjectSourceKind::Procedure, "CREATE PROCEDURE ...");
    let loaded = block_on(load_with_routine_fallback(&backend, &target(ObjectSourceKind::Procedure))).unwrap();
    assert_eq!(loaded.object_type, ObjectSourceKind::Procedure);
    assert!(loaded.raw.source.contains("CREATE PROCEDURE"));
    assert_eq!(backend.calls(), [ObjectSourceKind::Procedure]);
}

/// Review Focus 4, `OSLS:18`: an empty PROCEDURE is retried as FUNCTION.
#[test]
fn procedure_falls_back_to_function() {
    let backend = FakeSourceBackend::default()
        .answer(ObjectSourceKind::Procedure, "")
        .answer(ObjectSourceKind::Function, "CREATE FUNCTION ...");
    let loaded = block_on(load_with_routine_fallback(&backend, &target(ObjectSourceKind::Procedure))).unwrap();
    assert_eq!(loaded.object_type, ObjectSourceKind::Function);
    assert!(loaded.raw.source.contains("CREATE FUNCTION"));
    assert_eq!(backend.calls(), [ObjectSourceKind::Procedure, ObjectSourceKind::Function]);

    // And the reverse (`OSL:26`); a whitespace-only source counts as empty.
    let backend = FakeSourceBackend::default()
        .answer(ObjectSourceKind::Function, "  \n ")
        .answer(ObjectSourceKind::Procedure, "CREATE PROCEDURE ...");
    let loaded = block_on(load_with_routine_fallback(&backend, &target(ObjectSourceKind::Function))).unwrap();
    assert_eq!(loaded.object_type, ObjectSourceKind::Procedure);
}

/// `OSL:26`: PACKAGE ↔ PACKAGE_BODY.
#[test]
fn package_falls_back_to_body() {
    let backend = FakeSourceBackend::default()
        .answer(ObjectSourceKind::Package, "")
        .answer(ObjectSourceKind::PackageBody, "PACKAGE BODY pkg AS ...");
    let loaded = block_on(load_with_routine_fallback(&backend, &target(ObjectSourceKind::Package))).unwrap();
    assert_eq!(loaded.object_type, ObjectSourceKind::PackageBody);
    assert_eq!(backend.calls(), [ObjectSourceKind::Package, ObjectSourceKind::PackageBody]);

    let backend = FakeSourceBackend::default()
        .answer(ObjectSourceKind::PackageBody, "")
        .answer(ObjectSourceKind::Package, "PACKAGE pkg AS ...");
    let loaded = block_on(load_with_routine_fallback(&backend, &target(ObjectSourceKind::PackageBody))).unwrap();
    assert_eq!(loaded.object_type, ObjectSourceKind::Package);
}

/// `OSL:34-39`: a failing (or empty) fallback is swallowed and the empty primary stands, under the
/// requested type.
#[test]
fn fallback_errors_keep_primary() {
    let backend = FakeSourceBackend::default()
        .answer(ObjectSourceKind::Procedure, "")
        .fail(ObjectSourceKind::Function, "ORA-00942");
    let loaded = block_on(load_with_routine_fallback(&backend, &target(ObjectSourceKind::Procedure))).unwrap();
    assert_eq!(loaded.object_type, ObjectSourceKind::Procedure);
    assert_eq!(loaded.raw.source, "");
    assert_eq!(backend.calls().len(), 2);

    let backend =
        FakeSourceBackend::default().answer(ObjectSourceKind::Package, " ").answer(ObjectSourceKind::PackageBody, "");
    let loaded = block_on(load_with_routine_fallback(&backend, &target(ObjectSourceKind::Package))).unwrap();
    assert_eq!(loaded.object_type, ObjectSourceKind::Package);
    assert_eq!(loaded.raw.source, " ");

    // A primary error is the result (`OSL:21` is outside the `try`), with no fallback.
    let backend = FakeSourceBackend::default().fail(ObjectSourceKind::Procedure, "boom");
    let error = block_on(load_with_routine_fallback(&backend, &target(ObjectSourceKind::Procedure))).unwrap_err();
    assert_eq!(error, "boom");
    assert_eq!(backend.calls(), [ObjectSourceKind::Procedure]);
}

/// `OSL:26`: only the routine and package types fall back (dbx-core has no TABLE source kind; a view,
/// trigger or sequence stands for it).
#[test]
fn table_kind_has_no_fallback() {
    for kind in [
        ObjectSourceKind::View,
        ObjectSourceKind::MaterializedView,
        ObjectSourceKind::Trigger,
        ObjectSourceKind::Sequence,
        ObjectSourceKind::Event,
        ObjectSourceKind::Job,
        ObjectSourceKind::Type,
        ObjectSourceKind::TypeBody,
        ObjectSourceKind::Synonym,
    ] {
        assert!(routine_fallbacks(&kind).is_empty(), "{kind:?}");
    }
    let backend = FakeSourceBackend::default().answer(ObjectSourceKind::View, "");
    let loaded = block_on(load_with_routine_fallback(&backend, &target(ObjectSourceKind::View))).unwrap();
    assert_eq!(loaded.object_type, ObjectSourceKind::View);
    assert_eq!(backend.calls(), [ObjectSourceKind::View]);
}

/// `OSLS:32`, with the real core builder: Oracle's bare `ALL_SOURCE` text becomes deployable DDL.
#[test]
fn oracle_bare_procedure_is_wrapped() {
    let raw = "procedure BMS_SA_SETTOREC_PK is\nbegin\n  null;\nend;";
    let backend = FakeSourceBackend::default().answer(ObjectSourceKind::Procedure, raw);
    let mut t = target(ObjectSourceKind::Procedure);
    t.name = "BMS_SA_SETTOREC_PK".into();
    let loaded = block_on(load_editable_source(&backend, &t, DatabaseType::Oracle)).unwrap();
    assert!(loaded.editable_source.starts_with("CREATE OR REPLACE"), "{}", loaded.editable_source);
    assert_eq!(loaded.editable_source, format!("CREATE OR REPLACE {raw}"));
    assert_eq!(loaded.raw.source, raw);
    assert_eq!(loaded.object_type, ObjectSourceKind::Procedure);
}

/// `OSL:75`: a blank editable text (SQL Server's CREATE→ALTER rewrite of a blank source) falls back
/// to the raw source.
#[test]
fn blank_editable_source_falls_back_to_raw() {
    let backend = FakeSourceBackend::default().answer(ObjectSourceKind::Trigger, "  \n ");
    let loaded =
        block_on(load_editable_source(&backend, &target(ObjectSourceKind::Trigger), DatabaseType::SqlServer)).unwrap();
    assert_eq!(loaded.editable_source, "  \n ");

    // A target without a schema loads and builds with the database (`OSL:63`, `APP:2568`).
    let mut t = target(ObjectSourceKind::Trigger);
    t.schema = Some(String::new());
    assert_eq!(t.load_schema(), "ORCL");
    t.schema = None;
    assert_eq!(t.load_schema(), "ORCL");
}

// ---------------------------------------------------------------- rules

/// `RH:2531` (sidebar: JOB read-only) vs `APP:2575` (editor: JOB editable); `editable: false` never.
#[test]
fn editable_lists_differ_by_origin() {
    use ObjectSourceKind::*;
    for origin in [SourceOrigin::Sidebar, SourceOrigin::Editor] {
        for kind in [Sequence, Trigger, Type, TypeBody] {
            assert!(!source_is_editable(None, &kind, origin), "{kind:?} {origin:?}");
        }
        for kind in [View, Procedure, Function, Package, PackageBody, Event, MaterializedView] {
            assert!(source_is_editable(None, &kind, origin), "{kind:?} {origin:?}");
            assert!(source_is_editable(Some(true), &kind, origin), "{kind:?} {origin:?}");
            assert!(!source_is_editable(Some(false), &kind, origin), "{kind:?} {origin:?}");
        }
    }
    assert!(source_is_editable(None, &Job, SourceOrigin::Editor));
    assert!(!source_is_editable(None, &Job, SourceOrigin::Sidebar));
    assert!(!source_is_editable(Some(false), &Job, SourceOrigin::Editor));
}

/// `OSES:79-101`.
#[test]
fn edit_draft_rule_matches_vue() {
    let single_line = "CREATE VIEW `v_active_users` AS select `users`.`id` AS `id`,`users`.`name` AS `name` from `users` where (`users`.`active` = 1)";
    // MySQL view: the pretty-printed draft (issue #5057).
    let formatted = "CREATE VIEW `v_active_users` AS\nselect\n  `users`.`id` AS `id`";
    assert_eq!(
        resolve_edit_draft(Some(DatabaseType::Mysql), &ObjectSourceKind::View, formatted, single_line),
        formatted
    );
    // Other databases and types keep the editable source.
    let formatted = "CREATE VIEW v AS\nSELECT 1";
    assert_eq!(
        resolve_edit_draft(Some(DatabaseType::Postgres), &ObjectSourceKind::View, formatted, single_line),
        single_line
    );
    assert_eq!(
        resolve_edit_draft(Some(DatabaseType::Mysql), &ObjectSourceKind::Function, formatted, single_line),
        single_line
    );
    assert_eq!(resolve_edit_draft(None, &ObjectSourceKind::View, formatted, single_line), single_line);
    // A blank format falls back to the raw MySQL view source.
    assert_eq!(resolve_edit_draft(Some(DatabaseType::Mysql), &ObjectSourceKind::View, "", single_line), single_line);
    assert_eq!(resolve_edit_draft(Some(DatabaseType::Mysql), &ObjectSourceKind::View, "   ", single_line), single_line);
}

/// `OSES:49-77`.
#[test]
fn save_error_hint_matches_vue() {
    let hint = "Keep existing view columns unchanged and append new columns at the end.";
    let view = ObjectSourceKind::View;
    for message in [
        "ERROR: cannot drop columns from view",
        "ERROR: cannot change name of view column \"old_name\" to \"new_name\"",
        "ERROR: cannot change data type of view column \"amount\" from integer to bigint",
        "ERROR: ビューからは列を削除できません",
        "错误：无法从视图中删除列",
    ] {
        assert_eq!(format_save_error(message, DatabaseType::Postgres, &view, hint), format!("{message}\n\n{hint}"));
    }
    // PostgreSQL-compatible databases.
    assert_eq!(
        format_save_error("cannot change name of view column", DatabaseType::Kingbase, &view, hint),
        format!("cannot change name of view column\n\n{hint}")
    );
    // Unrelated errors, other databases, other types.
    assert_eq!(
        format_save_error("syntax error at or near SELECT", DatabaseType::Postgres, &view, hint),
        "syntax error at or near SELECT"
    );
    assert_eq!(format_save_error("SQLSTATE 42P16", DatabaseType::Mysql, &view, hint), "SQLSTATE 42P16");
    assert_eq!(
        format_save_error("SQLSTATE 42P16", DatabaseType::Postgres, &ObjectSourceKind::Procedure, hint),
        "SQLSTATE 42P16"
    );
    // Unrelated invalid_table_definition (42P16) errors.
    for message in
        ["Agent RPC error: SQLSTATE 42P16", "ERROR: ON COMMIT can only be used on temporary tables (SQLSTATE 42P16)"]
    {
        assert_eq!(format_save_error(message, DatabaseType::Postgres, &view, hint), message);
    }
    // Never twice.
    let formatted = format_save_error("ERROR: cannot drop columns from view", DatabaseType::Postgres, &view, hint);
    assert_eq!(format_save_error(&formatted, DatabaseType::Postgres, &view, hint), formatted);
}

// ---------------------------------------------------------------- saving (OSE:76-93, APP:1952-1989)

/// Review Focus 2, `OSES:29`: blanks dropped, one transaction, no per-statement call.
#[test]
fn informix_multi_statement_runs_one_transaction() {
    let input = strings(&["CREATE TEMP VIEW v AS SELECT 1", "  ", "DROP VIEW v", "CREATE VIEW v AS SELECT 2"]);
    let kept = strings(&["CREATE TEMP VIEW v AS SELECT 1", "DROP VIEW v", "CREATE VIEW v AS SELECT 2"]);
    assert_eq!(save_exec(DatabaseType::Informix, &input), Some(SaveExec::Transaction(kept.clone())));

    let mut ports = FakePorts::default();
    let outcome = block_on(run_object_source_save(DatabaseType::Informix, Ok(input), &mut ports));
    assert_eq!(outcome, SaveOutcome::Saved);
    assert_eq!(ports.executed(), [Call::Transaction(kept)]);

    // Through the real builder: an Informix view body is validate + drop/create; GBase 8s is Informix.
    for config in [config("informix"), {
        let mut gbase = config("gbase");
        gbase.driver_profile = Some("gbase8s".into());
        gbase
    }] {
        let request = save_request(config, ObjectSourceKind::View, "v_orders", "SELECT id FROM orders");
        let expected = built(DatabaseType::Informix, &request);
        assert!(expected.len() > 1, "{expected:?}");
        let mut ports = FakePorts::default();
        assert_eq!(block_on(save_object_source(request, &mut ports)), SaveOutcome::Saved);
        assert_eq!(ports.executed(), [Call::Transaction(expected)]);
        assert_eq!(ports.guards().len(), 1);
    }
}

/// `OSES:38`: other types run per statement, in order, blanks dropped.
#[test]
fn other_types_run_per_statement_in_order() {
    let input = strings(&["ALTER VIEW v AS SELECT 1", "", "ALTER VIEW v AS SELECT 2"]);
    let kept = strings(&["ALTER VIEW v AS SELECT 1", "ALTER VIEW v AS SELECT 2"]);
    assert_eq!(save_exec(DatabaseType::Mysql, &input), Some(SaveExec::PerStatement(kept.clone())));

    let mut ports = FakePorts::default();
    assert_eq!(block_on(run_object_source_save(DatabaseType::Mysql, Ok(input), &mut ports)), SaveOutcome::Saved);
    assert_eq!(ports.executed(), kept.into_iter().map(Call::Statement).collect::<Vec<_>>());

    // Through the real builder: a MySQL procedure is DROP IF EXISTS + CREATE.
    let request =
        save_request(config("mysql"), ObjectSourceKind::Procedure, "p", "CREATE PROCEDURE p() BEGIN SELECT 1; END");
    let expected = built(DatabaseType::Mysql, &request);
    assert!(expected.len() > 1, "{expected:?}");
    let mut ports = FakePorts::default();
    assert_eq!(block_on(save_object_source(request, &mut ports)), SaveOutcome::Saved);
    assert_eq!(ports.executed(), expected.into_iter().map(Call::Statement).collect::<Vec<_>>());
}

/// `OSE:80`: one Informix statement is not a transaction.
#[test]
fn informix_single_statement_runs_per_statement() {
    let input = strings(&["CREATE PROCEDURE p() END PROCEDURE;", " "]);
    assert_eq!(
        save_exec(DatabaseType::Informix, &input),
        Some(SaveExec::PerStatement(strings(&["CREATE PROCEDURE p() END PROCEDURE;"])))
    );

    let request = save_request(
        config("informix"),
        ObjectSourceKind::Procedure,
        "p",
        "CREATE PROCEDURE p() RETURNING INT; RETURN 1; END PROCEDURE",
    );
    let expected = built(DatabaseType::Informix, &request);
    assert_eq!(expected.len(), 1, "{expected:?}");
    let mut ports = FakePorts::default();
    assert_eq!(block_on(save_object_source(request, &mut ports)), SaveOutcome::Saved);
    assert_eq!(ports.executed(), [Call::Statement(expected[0].clone())]);
}

/// Review Focus 2: a refused guard sends nothing.
#[test]
fn refused_guard_executes_nothing() {
    let mut ports = FakePorts { refuse: true, ..FakePorts::default() };
    let request =
        save_request(config("mysql"), ObjectSourceKind::Procedure, "p", "CREATE PROCEDURE p() BEGIN SELECT 1; END");
    assert_eq!(block_on(save_object_source(request, &mut ports)), SaveOutcome::Cancelled);
    assert_eq!(ports.guards().len(), 1);
    assert!(ports.executed().is_empty(), "{:?}", ports.calls());

    // The Informix transaction too.
    let mut ports = FakePorts { refuse: true, ..FakePorts::default() };
    let request = save_request(config("informix"), ObjectSourceKind::View, "v", "SELECT 1 FROM t");
    assert_eq!(block_on(save_object_source(request, &mut ports)), SaveOutcome::Cancelled);
    assert!(ports.executed().is_empty(), "{:?}", ports.calls());
}

/// Review Focus 2, `APP:1979-1981`: only blank statements save without a guard and send nothing.
#[test]
fn blank_statements_save_without_guard() {
    assert_eq!(save_exec(DatabaseType::Postgres, &strings(&["", "  \n"])), None);
    assert_eq!(save_exec(DatabaseType::Informix, &[]), None);

    let mut ports = FakePorts::default();
    let outcome = block_on(run_object_source_save(DatabaseType::Postgres, Ok(strings(&["", " "])), &mut ports));
    assert_eq!(outcome, SaveOutcome::Saved);
    assert!(ports.calls().is_empty());

    // Through the real builder: SQL Server rewrites a blank routine source to a blank statement.
    let request = save_request(config("sqlserver"), ObjectSourceKind::Procedure, "p", "   ");
    assert!(built(DatabaseType::SqlServer, &request).iter().all(|sql| sql.trim().is_empty()));
    let mut ports = FakePorts::default();
    assert_eq!(block_on(save_object_source(request, &mut ports)), SaveOutcome::Saved);
    assert!(ports.calls().is_empty());
}

/// `APP:1985`: a builder error fails the save before any guard.
#[test]
fn builder_error_is_failed_without_guard() {
    let mut ports = FakePorts::default();
    let outcome = block_on(run_object_source_save(DatabaseType::Postgres, Err("bad source".into()), &mut ports));
    assert_eq!(outcome, SaveOutcome::Failed("bad source".into()));
    assert!(ports.calls().is_empty());
}

/// `APP:1966`, `OSD:163`: the guard reviews the non-blank statements joined with `";\n"`, before
/// anything runs.
#[test]
fn guard_reviews_joined_sql() {
    let mut ports = FakePorts::default();
    let statements = strings(&["DROP PROCEDURE IF EXISTS p;", "  ", "CREATE PROCEDURE p() BEGIN END;"]);
    assert_eq!(block_on(run_object_source_save(DatabaseType::Mysql, Ok(statements), &mut ports)), SaveOutcome::Saved);
    assert_eq!(
        ports.calls(),
        [
            Call::Guard("DROP PROCEDURE IF EXISTS p;;\nCREATE PROCEDURE p() BEGIN END;".into()),
            Call::Statement("DROP PROCEDURE IF EXISTS p;".into()),
            Call::Statement("CREATE PROCEDURE p() BEGIN END;".into()),
        ]
    );

    // Through the real builder.
    let request =
        save_request(config("mysql"), ObjectSourceKind::Procedure, "p", "CREATE PROCEDURE p() BEGIN SELECT 1; END");
    let expected = built(DatabaseType::Mysql, &request);
    let mut ports = FakePorts::default();
    block_on(save_object_source(request, &mut ports));
    assert_eq!(ports.guards(), [expected.join(";\n")]);
}

/// `OSE:87-93`: the statements run in order and stop at the first error, which is the outcome.
#[test]
fn first_failure_stops_the_rest() {
    let mut ports = FakePorts { fail_on: Some("s2".into()), ..FakePorts::default() };
    let outcome =
        block_on(run_object_source_save(DatabaseType::Postgres, Ok(strings(&["s1", "s2", "s3"])), &mut ports));
    assert_eq!(outcome, SaveOutcome::Failed("failed: s2".into()));
    assert_eq!(ports.executed(), [Call::Statement("s1".into()), Call::Statement("s2".into())]);
}
