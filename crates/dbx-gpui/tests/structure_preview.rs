//! P3.3 Task 5: the structure preview service (`structure::preview`) and the concurrent-index
//! helpers (`structure::concurrent`), against Vue `TableStructureEditor.vue:1632-1789` ("TSE"),
//! `concurrentIndexAvailability.ts`, `queryTimeout.ts` and `sqlBatchScript.ts` (the fixture's
//! `concurrent` section).
//!
//! The core-fixture tests build the draft equivalents of a `dbx-core` `table_structure_sql/tests.rs`
//! ("CT") case and expect that test's literal statements. The futures run on
//! `futures::executor::block_on`; the one held answer (`older_preview_result_is_ignored`) is a
//! oneshot the test releases, and `futures::poll!` drives the older preview to its await.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;

use dbx_core::models::connection::DatabaseType;
use dbx_core::table_structure_sql::{
    build_table_owner_change_sql, SqliteTableStructurePreview, TableOwnerChangeSqlOptions, TableStructureSqlOptions,
};
use dbx_gpui::editor::hover_sql::omit_ddl_identifier_quotes;
use dbx_gpui::sql::completion::parse_database_type;
use dbx_gpui::structure::capabilities::{structure_capabilities, StructureCaps, TableStructureCapabilities};
use dbx_gpui::structure::concurrent::{
    concurrent_index_availability, concurrent_index_blocking, concurrent_index_names_in_statements,
    normalize_unsupported_concurrent_indexes, query_timeout_secs_for_concurrent_index, ConcurrentAvailability,
    ConcurrentInputs, ConcurrentUnavailableReason, CONCURRENT_INDEX_QUERY_TIMEOUT_SECS,
};
use dbx_gpui::structure::draft::{
    ColumnDraft, ColumnExtra, ColumnIdentity, ColumnMeta, IndexDraft, IndexMeta, StructureDraftState,
};
use dbx_gpui::structure::metadata::{Sequencer, StructureTarget};
use dbx_gpui::structure::mysql::{
    build_mysql_auto_increment_counter_statement, MysqlAutoIncrementCounterDraft, MysqlTableEngineDraft,
};
use dbx_gpui::structure::preview::{
    can_apply, preview_sql_text, route, run_preview, structure_change_options, CanApplyInput, DdlEdit, PreviewInput,
    PreviewResult, PreviewRoute, StructurePreviewBackend, StructureWarning,
};
use futures::channel::oneshot;
use futures::future::{FutureExt, LocalBoxFuture};
use serde_json::{Map, Value};

const BLOCKS_SAVE: &str = "structureEditor.concurrentUnavailableBlocksSave";
const DDL_CONFLICT: &str = "structureEditor.ddlEditConflictsWithStructure";

// ---------------------------------------------------------------------------------------------
// Fixture and helpers
// ---------------------------------------------------------------------------------------------

fn fixture() -> &'static Value {
    static FIXTURE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    FIXTURE.get_or_init(|| serde_json::from_str(include_str!("fixtures/structure-parity.json")).expect("valid fixture"))
}

fn arr(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn db(value: &Value) -> Option<DatabaseType> {
    value.as_str().map(|name| parse_database_type(name).unwrap_or_else(|| panic!("fixture database type {name}")))
}

/// R4: null-valued keys read as missing.
fn strip_nulls(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            Value::Object(map.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), strip_nulls(v))).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(strip_nulls).collect()),
        other => other.clone(),
    }
}

fn run<F: Future>(future: F) -> F::Output {
    futures::executor::block_on(future)
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn column(name: &str, data_type: &str) -> ColumnDraft {
    ColumnDraft {
        id: name.to_string(),
        name: name.to_string(),
        data_type: data_type.to_string(),
        enum_values: None,
        is_nullable: true,
        default_value: String::new(),
        comment: String::new(),
        is_primary_key: false,
        extra: ColumnExtra::default(),
        character_set: None,
        collation: None,
        original: None,
        original_position: None,
        marked_for_drop: false,
        rest: Map::new(),
    }
}

fn column_meta(name: &str, data_type: &str, is_nullable: bool) -> ColumnMeta {
    ColumnMeta { name: name.to_string(), data_type: data_type.to_string(), is_nullable, ..ColumnMeta::default() }
}

/// An existing column whose draft equals its metadata (not a change on its own).
fn existing_column(name: &str, data_type: &str, position: usize) -> ColumnDraft {
    let mut draft = column(name, data_type);
    draft.original = Some(column_meta(name, data_type, true));
    draft.original_position = Some(position);
    draft
}

fn index(name: &str, columns: &[&str]) -> IndexDraft {
    IndexDraft {
        id: format!("new:{name}"),
        name: name.to_string(),
        columns: strings(columns),
        name_edited: None,
        is_unique: false,
        is_primary: false,
        filter: String::new(),
        index_type: String::new(),
        included_columns: Vec::new(),
        comment: String::new(),
        concurrently: None,
        column_opclasses: None,
        original: None,
        marked_for_drop: false,
        rest: Map::new(),
    }
}

fn index_meta(name: &str, columns: &[&str]) -> IndexMeta {
    IndexMeta { name: name.to_string(), columns: strings(columns), ..IndexMeta::default() }
}

fn target(db: DatabaseType, schema: Option<&str>, table: &str) -> StructureTarget {
    StructureTarget {
        connection_id: "c1".into(),
        database: "app".into(),
        catalog: None,
        schema: schema.map(str::to_string),
        metadata_schema: schema.unwrap_or("").to_string(),
        table_name: table.to_string(),
        db_type: Some(db),
        connection_db_type: Some(db),
        driver_profile: None,
        product_version: None,
    }
}

const KNOWN: ConcurrentInputs = ConcurrentInputs {
    partition_status_known: true,
    is_partitioned_parent: false,
    indexes_loading: false,
    availability_invalidated: false,
};

/// Owns everything a [`PreviewInput`] borrows. Defaults: quotes on, extended properties shown,
/// partition status known, nothing loading, the DDL untouched.
struct Case {
    target: StructureTarget,
    state: StructureDraftState,
    caps: StructureCaps,
    ddl: DdlEdit,
    show_extended_properties: bool,
    concurrent: ConcurrentInputs,
    engine: Option<MysqlTableEngineDraft>,
    engine_supported: bool,
    engine_loading: bool,
    engine_load_error: bool,
    can_build_mysql_auto_increment: bool,
    table_collation: Option<String>,
    generate_sql_quote_identifiers: bool,
    hydrating: bool,
    secondary_loading: bool,
}

impl Case {
    /// `table == ""` is create mode. The capabilities are the connection's own (native SQLite gets
    /// the rebuild strategy).
    fn new(db: DatabaseType, schema: Option<&str>, table: &str) -> Self {
        Self {
            target: target(db, schema, table),
            state: StructureDraftState { create_mode: table.is_empty(), ..StructureDraftState::default() },
            caps: structure_capabilities(Some(db), Some(db), None),
            ddl: DdlEdit { content: String::new(), draft: None },
            show_extended_properties: true,
            concurrent: KNOWN,
            engine: None,
            engine_supported: false,
            engine_loading: false,
            engine_load_error: false,
            can_build_mysql_auto_increment: false,
            table_collation: None,
            generate_sql_quote_identifiers: true,
            hydrating: false,
            secondary_loading: false,
        }
    }

    fn input(&self) -> PreviewInput<'_> {
        PreviewInput {
            target: &self.target,
            state: &self.state,
            caps: &self.caps,
            show_extended_properties: self.show_extended_properties,
            ddl: &self.ddl,
            concurrent: self.concurrent,
            engine: self.engine.as_ref(),
            engine_supported: self.engine_supported,
            engine_loading: self.engine_loading,
            engine_load_error: self.engine_load_error,
            can_build_mysql_auto_increment: self.can_build_mysql_auto_increment,
            table_collation: self.table_collation.as_deref(),
            generate_sql_quote_identifiers: self.generate_sql_quote_identifiers,
            hydrating: self.hydrating,
            secondary_loading: self.secondary_loading,
        }
    }

    fn route(&self) -> PreviewRoute {
        route(&self.input())
    }

    fn preview(&self, backend: &FakePreviewBackend) -> PreviewResult {
        run(run_preview(&self.input(), backend))
    }

    fn options(&self) -> TableStructureSqlOptions {
        structure_change_options(&self.input())
    }
}

/// The SQLite rebuild preview: scripted answers, ready or held, and a call counter.
#[derive(Default)]
struct FakePreviewBackend {
    calls: Cell<usize>,
    options: RefCell<Vec<TableStructureSqlOptions>>,
    answers: RefCell<VecDeque<LocalBoxFuture<'static, Result<SqliteTableStructurePreview, String>>>>,
}

impl FakePreviewBackend {
    fn answering(answer: Result<SqliteTableStructurePreview, String>) -> Self {
        let backend = Self::default();
        backend.push_ready(answer);
        backend
    }

    fn push_ready(&self, answer: Result<SqliteTableStructurePreview, String>) {
        self.answers.borrow_mut().push_back(futures::future::ready(answer).boxed_local());
    }

    fn push_held(&self) -> oneshot::Sender<Result<SqliteTableStructurePreview, String>> {
        let (sender, receiver) = oneshot::channel();
        self.answers.borrow_mut().push_back(receiver.map(|answer| answer.expect("held answer sent")).boxed_local());
        sender
    }
}

impl StructurePreviewBackend for FakePreviewBackend {
    fn preview_sqlite(
        &self,
        _t: &StructureTarget,
        options: TableStructureSqlOptions,
    ) -> LocalBoxFuture<'static, Result<SqliteTableStructurePreview, String>> {
        self.calls.set(self.calls.get() + 1);
        self.options.borrow_mut().push(options);
        self.answers
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| futures::future::ready(Err("no scripted answer".to_string())).boxed_local())
    }
}

fn sqlite_preview(statements: &[&str], revision: &str) -> SqliteTableStructurePreview {
    SqliteTableStructurePreview {
        statements: strings(statements),
        warnings: Vec::new(),
        schema_revision: revision.to_string(),
    }
}

/// Native SQLite, an existing `age` column changed from `integer` to `text` (`hasSqliteTypeChange`).
fn sqlite_type_change_case() -> Case {
    let mut case = Case::new(DatabaseType::Sqlite, None, "users");
    let mut age = existing_column("age", "integer", 0);
    age.data_type = "text".to_string();
    case.state.columns = vec![age];
    case
}

/// PostgreSQL edit mode, `public.users`, with one existing column and one new column `email`.
fn postgres_edit_with_new_column() -> Case {
    let mut case = Case::new(DatabaseType::Postgres, Some("public"), "users");
    case.state.columns = vec![existing_column("id", "integer", 0), column("email", "text")];
    case
}

fn key(key: &'static str) -> Vec<StructureWarning> {
    vec![StructureWarning::Key(key)]
}

// ---------------------------------------------------------------------------------------------
// Acceptance: core fixtures
// ---------------------------------------------------------------------------------------------

#[test]
fn preview_mysql_matches_core_builds_mysql_column_and_index_changes() {
    // CT:218 `builds_mysql_column_and_index_changes` (alter).
    let mut case = Case::new(DatabaseType::Mysql, None, "users");
    let mut renamed = column("display_name", "varchar(120)");
    renamed.is_nullable = false;
    renamed.default_value = "guest".to_string();
    renamed.comment = "Shown name".to_string();
    renamed.original = Some(ColumnMeta { comment: Some(String::new()), ..column_meta("name", "varchar(80)", true) });
    let mut email = column("email", "varchar(255)");
    email.is_nullable = false;
    let mut old_index = index("idx_old", &["name"]);
    old_index.marked_for_drop = true;
    old_index.original = Some(index_meta("idx_old", &["name"]));
    let mut email_index = index("uniq_users_email", &["email"]);
    email_index.is_unique = true;
    case.state.columns = vec![renamed, email];
    case.state.indexes = vec![old_index, email_index];

    assert_eq!(case.route(), PreviewRoute::Alter);
    let result = case.preview(&FakePreviewBackend::default());
    assert_eq!(result.warnings, Vec::<StructureWarning>::new());
    assert_eq!(
        result.statements,
        vec![
            "ALTER TABLE `users` CHANGE COLUMN `name` `display_name` varchar(120) NOT NULL DEFAULT 'guest' COMMENT 'Shown name';",
            "ALTER TABLE `users` ADD COLUMN `email` varchar(255) NOT NULL;",
            "DROP INDEX `idx_old` ON `users`;",
            "CREATE UNIQUE INDEX `uniq_users_email` ON `users` (`email`);",
        ]
    );
    assert_eq!(result.sqlite_schema_revision, None);
}

#[test]
fn preview_postgres_matches_core_builds_postgres_create_table_with_comments_and_index() {
    // CT:2322 `builds_postgres_create_table_with_comments_and_index` (create).
    let mut case = Case::new(DatabaseType::Postgres, Some("public"), "");
    case.state.new_table_name = "users".to_string();
    let mut id = column("id", "integer");
    id.is_nullable = false;
    id.is_primary_key = true;
    let mut name = column("name", "text");
    name.comment = "Display name".to_string();
    let mut idx = index("idx_users_name", &["name"]);
    idx.index_type = "gin".to_string();
    idx.comment = "search".to_string();
    case.state.columns = vec![id, name];
    case.state.indexes = vec![idx];

    assert_eq!(case.route(), PreviewRoute::Create);
    let result = case.preview(&FakePreviewBackend::default());
    assert_eq!(result.warnings, Vec::<StructureWarning>::new());
    assert_eq!(
        result.statements,
        vec![
            "CREATE TABLE \"public\".\"users\" (\n  \"id\" integer,\n  \"name\" text,\n  PRIMARY KEY (\"id\")\n);",
            "COMMENT ON COLUMN \"public\".\"users\".\"name\" IS 'Display name';",
            "CREATE INDEX \"idx_users_name\" ON \"public\".\"users\" USING GIN (\"name\");",
            "COMMENT ON INDEX \"idx_users_name\" IS 'search';",
        ]
    );
}

#[test]
fn preview_sqlserver_matches_core_sqlserver_add_column_with_identity() {
    // CT:3303 `sqlserver_add_column_with_identity` (alter); `extra.identity` is kept because the
    // extended properties are shown.
    let mut case = Case::new(DatabaseType::SqlServer, Some("dbo"), "orders");
    let mut id = column("id", "int");
    id.is_nullable = false;
    id.extra = ColumnExtra {
        auto_increment: Some(true),
        identity: Some(ColumnIdentity {
            seed: Some(serde_json::Number::from(10_i64)),
            increment: Some(serde_json::Number::from(2_i64)),
            ..ColumnIdentity::default()
        }),
        ..ColumnExtra::default()
    };
    case.state.columns = vec![id];

    assert_eq!(case.route(), PreviewRoute::Alter);
    let result = case.preview(&FakePreviewBackend::default());
    assert_eq!(result.warnings, Vec::<StructureWarning>::new());
    assert_eq!(result.statements, vec!["ALTER TABLE [dbo].[orders] ADD [id] int NOT NULL IDENTITY(10, 2);"]);
}

#[test]
fn preview_oracle_matches_core_oracle_create_table_preserves_character_length_units() {
    // CT:1169 `oracle_create_table_preserves_character_length_units` (create). The CT test asserts
    // `contains` on the first statement, so this does too.
    let mut case = Case::new(DatabaseType::Oracle, Some("DBX_APP"), "");
    case.state.new_table_name = "DBX_ISSUE_4739".to_string();
    case.state.columns = vec![column("BYTE_COL", "VARCHAR2(12 BYTE)"), column("CHAR_COL", "VARCHAR2(12 CHAR)")];

    assert_eq!(case.route(), PreviewRoute::Create);
    let result = case.preview(&FakePreviewBackend::default());
    assert!(result.statements[0].contains("BYTE_COL VARCHAR2(12 BYTE)"), "{:?}", result.statements);
    assert!(result.statements[0].contains("CHAR_COL VARCHAR2(12 CHAR)"), "{:?}", result.statements);
}

#[test]
fn preview_sqlite_matches_core_qualifies_attached_sqlite_table_and_index_changes() {
    // CT:2506 `qualifies_attached_sqlite_table_and_index_changes`: native SQLite without a type
    // change takes the alter route, not the rebuild preview.
    let mut case = Case::new(DatabaseType::Sqlite, Some("analytics"), "users");
    let mut old_index = index("idx_users_old", &["email"]);
    old_index.marked_for_drop = true;
    old_index.original = Some(index_meta("idx_users_old", &["email"]));
    case.state.columns = vec![column("email", "text")];
    case.state.indexes = vec![old_index, index("idx_users_email", &["email"])];

    assert_eq!(case.route(), PreviewRoute::Alter);
    let backend = FakePreviewBackend::default();
    let result = case.preview(&backend);
    assert_eq!(backend.calls.get(), 0);
    assert_eq!(result.warnings, Vec::<StructureWarning>::new());
    assert_eq!(
        result.statements,
        vec![
            "ALTER TABLE \"analytics\".\"users\" ADD COLUMN \"email\" text;",
            "DROP INDEX \"analytics\".\"idx_users_old\";",
            "CREATE INDEX \"analytics\".\"idx_users_email\" ON \"users\" (\"email\");",
        ]
    );
    assert_eq!(result.sqlite_schema_revision, None);
}

#[test]
fn preview_clickhouse_matches_core_builds_clickhouse_nullable_comment_and_reorder_statements() {
    // CT:3936 `builds_clickhouse_nullable_comment_and_reorder_statements` (alter).
    let mut case = Case::new(DatabaseType::ClickHouse, None, "events");
    let mut source = column("source", "String");
    source.comment = "traffic source".to_string();
    let mut status = column("status", "Nullable(String)");
    status.is_nullable = false;
    status.comment = "current status".to_string();
    status.original = Some(ColumnMeta {
        column_default: Some("'pending'".to_string()),
        comment: Some("old status".to_string()),
        ..column_meta("status", "Nullable(String)", true)
    });
    case.state.columns = vec![source, status];

    assert_eq!(case.route(), PreviewRoute::Alter);
    let result = case.preview(&FakePreviewBackend::default());
    assert_eq!(result.warnings, Vec::<StructureWarning>::new());
    assert_eq!(
        result.statements,
        vec![
            "ALTER TABLE \"events\" ADD COLUMN \"source\" Nullable(String);",
            "ALTER TABLE \"events\" COMMENT COLUMN \"source\" 'traffic source';",
            "ALTER TABLE \"events\" MODIFY COLUMN \"status\" REMOVE DEFAULT;",
            "ALTER TABLE \"events\" MODIFY COLUMN \"status\" String;",
            "ALTER TABLE \"events\" COMMENT COLUMN \"status\" 'current status';",
        ]
    );
}

// ---------------------------------------------------------------------------------------------
// Routing
// ---------------------------------------------------------------------------------------------

#[test]
fn native_sqlite_type_change_routes_to_rebuild_preview() {
    // TSE:1734 (the rebuild preview), :1757-1758 (its statements keep their quotes), :1760.
    let mut case = sqlite_type_change_case();
    case.generate_sql_quote_identifiers = false;
    let quoted = [
        "CREATE TABLE \"__dbx_users_new\" (\"age\" text);",
        "INSERT INTO \"__dbx_users_new\" (\"age\") SELECT \"age\" FROM \"users\";",
    ];
    let backend = FakePreviewBackend::answering(Ok(sqlite_preview(&quoted, "rev-1")));

    assert_eq!(case.route(), PreviewRoute::SqliteRebuild);
    let result = case.preview(&backend);
    assert_eq!(backend.calls.get(), 1);
    assert_eq!(result.statements, strings(&quoted), "byte for byte, quotes kept with the setting off");
    assert_eq!(result.warnings, Vec::<StructureWarning>::new());
    assert_eq!(result.sqlite_schema_revision.as_deref(), Some("rev-1"));
    let options = backend.options.borrow();
    assert_eq!(options[0].table_name, "users");
    assert_eq!(options[0].columns[0].data_type, "text");

    // A non-native SQLite connection has no rebuild strategy: the alter route.
    let mut rqlite = sqlite_type_change_case();
    rqlite.caps = structure_capabilities(Some(DatabaseType::Sqlite), None, None);
    assert_eq!(rqlite.route(), PreviewRoute::Alter);
}

#[test]
fn quotes_omitted_per_statement_unless_setting() {
    // TSE:1758: `omitDdlIdentifierQuotes(statement, sqlFormatDialectForDbType(databaseType))`.
    let mut case = postgres_edit_with_new_column();
    let quoted = case.preview(&FakePreviewBackend::default()).statements;
    assert!(!quoted.is_empty());
    assert!(quoted.iter().all(|statement| statement.contains("\"users\"")), "{quoted:?}");

    case.generate_sql_quote_identifiers = false;
    let unquoted = case.preview(&FakePreviewBackend::default()).statements;
    let expected: Vec<String> =
        quoted.iter().map(|statement| omit_ddl_identifier_quotes(statement, "postgres")).collect();
    assert_eq!(unquoted, expected);
    assert!(unquoted.iter().all(|statement| !statement.contains("\"users\"") && statement.contains("users")));
}

#[test]
fn no_pending_changes_gives_empty_without_building() {
    // TSE:1639-1645.
    let mut case = Case::new(DatabaseType::Sqlite, None, "users");
    case.state.columns = vec![existing_column("id", "integer", 0)];
    let backend = FakePreviewBackend::answering(Ok(sqlite_preview(&["unused"], "rev")));

    assert_eq!(case.route(), PreviewRoute::Empty);
    assert_eq!(case.preview(&backend), PreviewResult::default());
    assert_eq!(backend.calls.get(), 0);

    // Hydrating with nothing pending is still empty (the empty check comes first, TSE:1639).
    case.hydrating = true;
    assert_eq!(case.route(), PreviewRoute::Empty);
}

#[test]
fn deferred_while_hydrating_or_secondary_loading() {
    // TSE:1651-1657.
    let mut case = postgres_edit_with_new_column();
    case.hydrating = true;
    assert_eq!(case.route(), PreviewRoute::Deferred);
    assert_eq!(case.preview(&FakePreviewBackend::default()), PreviewResult::default());

    case.hydrating = false;
    case.secondary_loading = true;
    assert_eq!(case.route(), PreviewRoute::Deferred);

    // Create mode does not wait for secondary metadata.
    let mut create = Case::new(DatabaseType::Postgres, Some("public"), "");
    create.state.new_table_name = "t".to_string();
    create.state.columns = vec![column("id", "integer")];
    create.secondary_loading = true;
    assert_eq!(create.route(), PreviewRoute::Create);
}

#[test]
fn ddl_draft_alone_previews_split_statements() {
    // TSE:1698-1708 with `ddlDraftStatements` (TSE:208-214, `statement_ranges`).
    let mut case = Case::new(DatabaseType::Postgres, Some("public"), "users");
    case.state.columns = vec![existing_column("x", "integer", 0)];
    case.ddl = DdlEdit {
        content: "CREATE TABLE t (x int);".to_string(),
        draft: Some("CREATE INDEX a ON t(x);\nDROP INDEX b;".to_string()),
    };
    assert!(case.ddl.is_dirty());
    assert!(case.ddl.editing_enabled(false));
    assert!(!case.ddl.editing_enabled(true));

    assert_eq!(case.route(), PreviewRoute::DdlScript);
    let result = case.preview(&FakePreviewBackend::default());
    assert_eq!(result.statements, vec!["CREATE INDEX a ON t(x)", "DROP INDEX b"]);
    assert_eq!(result.warnings, Vec::<StructureWarning>::new());
    assert_eq!(result.sqlite_schema_revision, None);

    // A dirty DDL skips the hydration wait (TSE:1651).
    case.hydrating = true;
    case.secondary_loading = true;
    assert_eq!(case.route(), PreviewRoute::DdlScript);

    // Whitespace-only edits are not dirty (TSE:196); an untouched draft has no statements.
    let trimmed = DdlEdit {
        content: "CREATE TABLE t (x int);".to_string(),
        draft: Some("  CREATE TABLE t (x int);\n".to_string()),
    };
    assert!(!trimmed.is_dirty());
    assert!(DdlEdit { content: "x".to_string(), draft: None }.statements(Some(DatabaseType::Postgres)).is_empty());
}

#[test]
fn ddl_draft_with_structure_edits_returns_conflict_warning() {
    // Review Focus 2. TSE:1698-1704: a dirty DDL with pending structure edits builds nothing.
    let mut case = postgres_edit_with_new_column();
    case.ddl = DdlEdit {
        content: "CREATE TABLE users (id integer);".to_string(),
        draft: Some("DROP TABLE users;".to_string()),
    };

    assert_eq!(case.route(), PreviewRoute::Blocked);
    let result = case.preview(&FakePreviewBackend::default());
    assert_eq!(result.statements, Vec::<String>::new());
    assert_eq!(result.warnings, key(DDL_CONFLICT));
    assert_eq!(result.sqlite_schema_revision, None);
}

#[test]
fn stale_concurrent_flag_blocks_preview_without_building() {
    // Review Focus 2. Layer B (TSE:1718-1729, :3498-3504): a new index flagged `concurrently` while
    // the partition status is unknown never reaches the builder.
    let mut case = Case::new(DatabaseType::Postgres, Some("public"), "users");
    let mut idx = index("idx_users_email", &["email"]);
    idx.concurrently = Some(true);
    case.state.columns = vec![existing_column("email", "text", 0)];
    case.state.indexes = vec![idx];
    case.concurrent.partition_status_known = false;

    assert_eq!(case.route(), PreviewRoute::Blocked);
    let backend = FakePreviewBackend::default();
    let result = case.preview(&backend);
    assert_eq!(result.statements, Vec::<String>::new());
    assert_eq!(result.warnings, key(BLOCKS_SAVE));
    assert_eq!(backend.calls.get(), 0);

    // While the indexes load the availability is unknown as well (TSE:3452).
    case.concurrent = ConcurrentInputs { indexes_loading: true, ..KNOWN };
    assert_eq!(case.route(), PreviewRoute::Blocked);

    // Once the status is verified, the same draft builds a concurrent index.
    case.concurrent = KNOWN;
    assert_eq!(case.route(), PreviewRoute::Alter);
    let built = case.preview(&FakePreviewBackend::default());
    assert!(built.statements.iter().any(|statement| statement.contains("CONCURRENTLY")), "{built:?}");
}

#[test]
fn invalidated_availability_blocks_preview() {
    // Review Focus 2. TSE:1687-1696: no SQL while the availability is invalidated, even for a
    // dirty DDL draft (the check comes first).
    let mut case = postgres_edit_with_new_column();
    case.concurrent.availability_invalidated = true;

    assert_eq!(case.route(), PreviewRoute::Blocked);
    let result = case.preview(&FakePreviewBackend::default());
    assert_eq!(result.statements, Vec::<String>::new());
    assert_eq!(result.warnings, key(BLOCKS_SAVE));

    case.ddl =
        DdlEdit { content: "CREATE TABLE users (id integer);".to_string(), draft: Some("SELECT 1;".to_string()) };
    let result = case.preview(&FakePreviewBackend::default());
    assert_eq!(result.statements, Vec::<String>::new());
    assert_eq!(result.warnings, key(BLOCKS_SAVE));
}

// ---------------------------------------------------------------------------------------------
// Appended statements and builder options
// ---------------------------------------------------------------------------------------------

#[test]
fn owner_statement_appended_for_postgres_edit_mode() {
    // TSE:1735-1743, :1756.
    let mut case = postgres_edit_with_new_column();
    case.state.table_owner = "app_user".to_string();
    case.state.original_table_owner = "app_user".to_string();
    let structure = case.preview(&FakePreviewBackend::default()).statements;
    assert!(!structure.is_empty());

    case.state.table_owner = "reporting".to_string();
    let owner = build_table_owner_change_sql(TableOwnerChangeSqlOptions {
        database_type: Some(DatabaseType::Postgres),
        schema: Some("public".to_string()),
        table_name: "users".to_string(),
        owner: "reporting".to_string(),
        original_owner: "app_user".to_string(),
    });
    assert_eq!(owner.statements.len(), 1);
    let result = case.preview(&FakePreviewBackend::default());
    let expected: Vec<String> = structure.iter().cloned().chain(owner.statements.iter().cloned()).collect();
    assert_eq!(result.statements, expected);
    assert_eq!(result.warnings, Vec::<StructureWarning>::new());

    // Create mode has no owner (TSE:1142).
    let mut create = Case::new(DatabaseType::Postgres, Some("public"), "");
    create.state.new_table_name = "users".to_string();
    create.state.columns = vec![column("id", "integer")];
    create.state.table_owner = "reporting".to_string();
    create.state.original_table_owner = "app_user".to_string();
    let result = create.preview(&FakePreviewBackend::default());
    assert!(!result.statements.is_empty());
    assert!(result.statements.iter().all(|statement| !statement.contains("OWNER TO")), "{result:?}");
}

#[test]
fn mysql_auto_increment_appended_when_changed() {
    // TSE:1744-1753, :1756; schema = `props.schema || props.database`.
    let mut case = Case::new(DatabaseType::Mysql, None, "users");
    case.state.columns = vec![existing_column("id", "int", 0)];
    case.state.mysql_auto_increment_value = Some("100".to_string());
    case.state.original_mysql_auto_increment_value = Some("1".to_string());
    case.can_build_mysql_auto_increment = true;
    let draft =
        MysqlAutoIncrementCounterDraft { value: Some("100".to_string()), original_value: Some("1".to_string()) };
    let statement = build_mysql_auto_increment_counter_statement(
        true,
        &draft,
        Some(DatabaseType::Mysql),
        None,
        Some("app"),
        "users",
    )
    .expect("core builds the counter")
    .expect("a changed counter");

    let result = case.preview(&FakePreviewBackend::default());
    assert_eq!(result.statements, vec![statement.clone()]);

    // After the structure statements.
    case.state.columns.push(column("email", "varchar(255)"));
    let result = case.preview(&FakePreviewBackend::default());
    assert_eq!(result.statements.len(), 2);
    assert_eq!(result.statements.last(), Some(&statement));

    // Not buildable (loading, load error or unsupported): no counter statement.
    case.can_build_mysql_auto_increment = false;
    let result = case.preview(&FakePreviewBackend::default());
    assert_eq!(result.statements.len(), 1);
    assert!(!result.statements.contains(&statement));
}

#[test]
fn engine_option_only_when_supported_and_loaded() {
    // TSE:1678 `mysqlTableEngineSqlOption(.., supportsMysqlEngine && !loading && !loadError)`.
    let mut case = Case::new(DatabaseType::Mysql, None, "users");
    case.engine = Some(MysqlTableEngineDraft { value: "MyISAM".to_string(), original_value: "InnoDB".to_string() });
    case.engine_supported = true;
    assert_eq!(case.options().mysql_engine.as_deref(), Some("MyISAM"));

    case.engine_loading = true;
    assert_eq!(case.options().mysql_engine, None);
    case.engine_loading = false;
    case.engine_load_error = true;
    assert_eq!(case.options().mysql_engine, None);
    case.engine_load_error = false;
    case.engine_supported = false;
    assert_eq!(case.options().mysql_engine, None);

    // Without an explicit draft the state's engine fields are used.
    case.engine_supported = true;
    case.engine = None;
    case.state.mysql_table_engine = "MyISAM".to_string();
    case.state.original_mysql_table_engine = "myisam".to_string();
    assert_eq!(case.options().mysql_engine, None, "a case-only change is no change in edit mode");
    case.state.original_mysql_table_engine = "InnoDB".to_string();
    assert_eq!(case.options().mysql_engine.as_deref(), Some("MyISAM"));
}

#[test]
fn extended_properties_hidden_send_empty_extra() {
    // TSE:1672: hidden extended properties send `extra: {}`.
    let mut case = Case::new(DatabaseType::SqlServer, Some("dbo"), "orders");
    let mut id = column("id", "int");
    id.is_nullable = false;
    id.extra = ColumnExtra {
        auto_increment: Some(true),
        identity: Some(ColumnIdentity {
            seed: Some(serde_json::Number::from(10_i64)),
            increment: Some(serde_json::Number::from(2_i64)),
            ..ColumnIdentity::default()
        }),
        ..ColumnExtra::default()
    };
    case.state.columns = vec![id];

    case.show_extended_properties = false;
    let options = case.options();
    assert_eq!(options.columns[0].extra, Some(ColumnExtra::default().to_core()));
    let result = case.preview(&FakePreviewBackend::default());
    assert!(result.statements.iter().all(|statement| !statement.contains("IDENTITY")), "{result:?}");
    assert!(case.state.columns[0].extra.identity.is_some(), "the draft itself is untouched");

    case.show_extended_properties = true;
    assert!(case.options().columns[0].extra.as_ref().is_some_and(|extra| extra.identity.is_some()));
}

#[test]
fn included_columns_stripped_when_capability_off() {
    // TSE:1673 `sanitizeStructureIndexesForCapabilities`.
    let mut case = Case::new(DatabaseType::Postgres, Some("public"), "users");
    let mut idx = index("idx_users_name", &["name"]);
    idx.included_columns = strings(&["created_at"]);
    case.state.indexes = vec![idx];

    case.caps.caps.index_include = true;
    assert_eq!(case.options().indexes[0].included_columns, strings(&["created_at"]));
    case.caps.caps.index_include = false;
    assert_eq!(case.options().indexes[0].included_columns, Vec::<String>::new());
    assert_eq!(case.state.indexes[0].included_columns, strings(&["created_at"]), "the draft itself is untouched");
}

#[test]
fn gaussdb_m_profile_sets_flag() {
    // TSE:1681: `driver_profile?.toLowerCase() === "gaussdb-m"`.
    let mut case = Case::new(DatabaseType::Gaussdb, Some("public"), "users");
    assert!(!case.options().is_gaussdb_m_mode);
    case.target.driver_profile = Some("GaussDB-M".to_string());
    assert!(case.options().is_gaussdb_m_mode);
    case.target.driver_profile = Some("gaussdb".to_string());
    assert!(!case.options().is_gaussdb_m_mode);
}

#[test]
fn options_carry_target_comment_collation_and_partition() {
    // TSE:1666-1680.
    let mut case = Case::new(DatabaseType::Mysql, Some("shop"), "orders");
    case.state.table_comment = "new".to_string();
    case.state.original_table_comment = "old".to_string();
    case.table_collation = Some(String::new());
    case.concurrent.is_partitioned_parent = true;
    let options = case.options();
    assert_eq!(options.schema.as_deref(), Some("shop"));
    assert_eq!(options.table_name, "orders");
    assert_eq!(options.table_comment.as_deref(), Some("new"));
    assert_eq!(options.original_table_comment.as_deref(), Some("old"));
    assert_eq!(options.table_collation, None, "`|| undefined`");
    assert!(options.partitioned);

    case.table_collation = Some("utf8mb4_general_ci".to_string());
    assert_eq!(case.options().table_collation.as_deref(), Some("utf8mb4_general_ci"));

    let mut create = Case::new(DatabaseType::Mysql, Some("shop"), "");
    create.state.new_table_name = "  fresh  ".to_string();
    create.state.original_table_comment = "ignored".to_string();
    let options = create.options();
    assert_eq!(options.table_name, "fresh");
    assert_eq!(options.original_table_comment, None);
}

#[test]
fn builder_error_becomes_text_warning() {
    // TSE:1761-1765.
    let case = sqlite_type_change_case();
    let backend = FakePreviewBackend::answering(Err("x".to_string()));
    let result = case.preview(&backend);
    assert_eq!(backend.calls.get(), 1);
    assert_eq!(result.warnings, vec![StructureWarning::Text("x".to_string())]);
    assert_eq!(result.statements, Vec::<String>::new());
    assert_eq!(result.sqlite_schema_revision, None);
}

// ---------------------------------------------------------------------------------------------
// Staleness and apply gate
// ---------------------------------------------------------------------------------------------

#[test]
fn older_preview_result_is_ignored() {
    // Review Focus 3. TSE:1686 + :1755: each preview takes a request id; a result is applied only
    // while its id is current, so an older preview that finishes last changes nothing.
    let case = sqlite_type_change_case();
    let backend = FakePreviewBackend::default();
    let release_first = backend.push_held();
    backend.push_ready(Ok(sqlite_preview(&["second"], "rev-2")));
    let seq = Sequencer::default();
    let mut applied: Option<PreviewResult> = None;

    run(async {
        let input = case.input();
        let first_id = seq.begin();
        let mut first = Box::pin(run_preview(&input, &backend));
        assert!(futures::poll!(first.as_mut()).is_pending(), "the first preview waits on the backend");

        let second_id = seq.begin();
        let second = run_preview(&input, &backend).await;
        if seq.is_current(second_id) {
            applied = Some(second);
        }

        release_first.send(Ok(sqlite_preview(&["first"], "rev-1"))).expect("first preview still waiting");
        let first = first.await;
        assert_eq!(first.sqlite_schema_revision.as_deref(), Some("rev-1"), "the older preview did finish");
        assert!(!seq.is_current(first_id));
        assert!(seq.is_current(second_id));
        if seq.is_current(first_id) {
            applied = Some(first);
        }
    });

    assert_eq!(backend.calls.get(), 2);
    let applied = applied.expect("the current preview applied");
    assert_eq!(applied.statements, vec!["second"]);
    assert_eq!(applied.sqlite_schema_revision.as_deref(), Some("rev-2"));
}

fn passing() -> CanApplyInput {
    CanApplyInput {
        loading: false,
        saving: false,
        post_save_refreshing: false,
        secondary_loading: false,
        engine_loading: false,
        preview_loading: false,
        preview_pending: false,
        statements: 1,
        warnings: 0,
        availability_invalidated: false,
        sqlite_type_change: false,
        sqlite_revision: false,
        connection_id: true,
        create_mode: false,
        new_table_name: false,
        table_name: true,
    }
}

#[test]
fn sqlite_type_change_without_revision_cannot_apply() {
    // Review Focus 2. TSE:1786 `(!hasSqliteTypeChange || !!sqliteSchemaRevision)`; Vue keeps a
    // string revision even when empty (TSE:1760), and `!!""` is false.
    let case = sqlite_type_change_case();
    for (revision, expected) in [("", false), ("rev-1", true)] {
        let result = case.preview(&FakePreviewBackend::answering(Ok(sqlite_preview(&["rebuild"], revision))));
        let input = CanApplyInput {
            statements: result.statements.len(),
            warnings: result.warnings.len(),
            sqlite_type_change: true,
            sqlite_revision: result.sqlite_schema_revision.as_deref().is_some_and(|revision| !revision.is_empty()),
            ..passing()
        };
        assert_eq!(can_apply(&input), expected, "revision {revision:?}");
    }
    assert!(!can_apply(&CanApplyInput { sqlite_type_change: true, sqlite_revision: false, ..passing() }));
    assert!(can_apply(&CanApplyInput { sqlite_type_change: true, sqlite_revision: true, ..passing() }));
}

#[test]
fn can_apply_matches_vue_conditions() {
    // TSE:1774-1789, each condition flipped once from a passing baseline.
    assert!(can_apply(&passing()));
    let flips: [(&str, CanApplyInput, bool); 16] = [
        ("loading", CanApplyInput { loading: true, ..passing() }, false),
        ("saving", CanApplyInput { saving: true, ..passing() }, false),
        ("post_save_refreshing", CanApplyInput { post_save_refreshing: true, ..passing() }, false),
        ("secondary_loading", CanApplyInput { secondary_loading: true, ..passing() }, false),
        ("engine_loading", CanApplyInput { engine_loading: true, ..passing() }, false),
        ("preview_loading", CanApplyInput { preview_loading: true, ..passing() }, false),
        ("preview_pending", CanApplyInput { preview_pending: true, ..passing() }, false),
        ("statements", CanApplyInput { statements: 0, ..passing() }, false),
        ("warnings", CanApplyInput { warnings: 1, ..passing() }, false),
        ("availability_invalidated", CanApplyInput { availability_invalidated: true, ..passing() }, false),
        ("sqlite_type_change", CanApplyInput { sqlite_type_change: true, ..passing() }, false),
        ("sqlite_revision", CanApplyInput { sqlite_revision: true, ..passing() }, true),
        ("connection_id", CanApplyInput { connection_id: false, ..passing() }, false),
        ("create_mode", CanApplyInput { create_mode: true, ..passing() }, false),
        ("new_table_name", CanApplyInput { new_table_name: true, ..passing() }, true),
        ("table_name", CanApplyInput { table_name: false, ..passing() }, false),
    ];
    for (field, input, expected) in flips {
        assert_eq!(can_apply(&input), expected, "{field}");
    }
    // Create mode needs the new name, not the table name.
    let create = CanApplyInput { create_mode: true, new_table_name: true, table_name: false, ..passing() };
    assert!(can_apply(&create));
}

// ---------------------------------------------------------------------------------------------
// Fixture: the `concurrent` section
// ---------------------------------------------------------------------------------------------

#[test]
fn preview_sql_text_uses_go_for_sqlserver() {
    // `joinSqlStatementsForScript` (sqlBatchScript.ts:9-12) via `previewSqlText` (TSE:145).
    let cases = arr(&fixture()["concurrent"]["joinSqlStatementsForScript"]);
    assert!(!cases.is_empty());
    for case in cases {
        let statements: Vec<String> = serde_json::from_value(case["statements"].clone()).expect("statements");
        let db = db(&case["databaseType"]);
        assert_eq!(preview_sql_text(&statements, db), case["result"].as_str().expect("result"), "{case}");
    }
}

fn reason(name: &str) -> ConcurrentUnavailableReason {
    match name {
        "existing" => ConcurrentUnavailableReason::Existing,
        "partitioned" => ConcurrentUnavailableReason::Partitioned,
        "unknown" => ConcurrentUnavailableReason::Unknown,
        "primary" => ConcurrentUnavailableReason::Primary,
        "markedForDrop" => ConcurrentUnavailableReason::MarkedForDrop,
        "unsupported" => ConcurrentUnavailableReason::Unsupported,
        other => panic!("unknown reason {other}"),
    }
}

#[test]
fn concurrent_helpers_match_vue() {
    let section = &fixture()["concurrent"];

    // CIA:35-43 over the full 2^7 input matrix.
    let availability = arr(&section["availability"]);
    assert_eq!(availability.len(), 128);
    for case in availability {
        let flag = |name: &str| case["input"][name].as_bool().expect("availability input");
        let mut draft = index("idx", &["a"]);
        draft.original = flag("hasOriginal").then(|| index_meta("idx", &["a"]));
        draft.is_primary = flag("isPrimary");
        draft.marked_for_drop = flag("markedForDrop");
        let caps = TableStructureCapabilities {
            index_concurrent: flag("supportsIndexConcurrent"),
            create_index: flag("supportsCreateIndex"),
            ..TableStructureCapabilities::default()
        };
        let inputs = ConcurrentInputs {
            partition_status_known: flag("partitionStatusKnown"),
            is_partitioned_parent: flag("isPartitionedParent"),
            indexes_loading: false,
            availability_invalidated: false,
        };
        let expected = ConcurrentAvailability {
            enabled: case["result"]["enabled"].as_bool().expect("enabled"),
            reason: case["result"]["reason"].as_str().map(reason),
        };
        assert_eq!(concurrent_index_availability(&draft, &caps, &inputs), expected, "{case}");
        // TSE:3452: unknown while the indexes load, whatever the inputs.
        let loading = ConcurrentInputs { indexes_loading: true, ..inputs };
        assert_eq!(
            concurrent_index_availability(&draft, &caps, &loading),
            ConcurrentAvailability { enabled: false, reason: Some(ConcurrentUnavailableReason::Unknown) }
        );
    }

    // CIA:53 over the names corpus.
    let names = arr(&section["names"]);
    assert!(!names.is_empty());
    for case in names {
        let statements: Vec<String> = serde_json::from_value(case["statements"].clone()).expect("statements");
        let expected: Vec<String> = serde_json::from_value(case["result"].clone()).expect("names");
        assert_eq!(concurrent_index_names_in_statements(&statements), expected, "{case}");
    }

    // CIA:70-80 as layer A runs it (TSE:3478-3486). The fixture records the raw helper; for a
    // dialect without concurrent builds (gaussdb) layer A is a no-op (TSE:3482).
    let normalize = arr(&section["normalize"]);
    assert_eq!(normalize.len(), 24);
    for case in normalize {
        let db = db(&case["databaseType"]);
        let caps = structure_capabilities(db, db, None).caps;
        assert_eq!(caps.index_concurrent, case["indexConcurrent"].as_bool().expect("indexConcurrent"), "{case}");
        assert_eq!(caps.create_index, case["createIndex"].as_bool().expect("createIndex"), "{case}");
        let indexes: Vec<IndexDraft> = serde_json::from_value(case["indexes"].clone()).expect("index drafts");
        let inputs = ConcurrentInputs {
            partition_status_known: case["partitionStatusKnown"].as_bool().expect("known"),
            is_partitioned_parent: case["isPartitionedParent"].as_bool().expect("partitioned"),
            indexes_loading: false,
            availability_invalidated: false,
        };
        let (normalized, invalidated) = normalize_unsupported_concurrent_indexes(indexes.clone(), &caps, &inputs);
        let label = format!("{} / {} / {}", case["name"], case["inputs"], case["databaseType"]);
        if caps.index_concurrent {
            let expected_ids: Vec<String> =
                serde_json::from_value(case["result"]["invalidatedIds"].clone()).expect("invalidated ids");
            assert_eq!(invalidated, expected_ids, "{label}");
            assert_eq!(
                strip_nulls(&serde_json::to_value(&normalized).expect("serialize")),
                strip_nulls(&case["result"]["indexes"]),
                "{label}"
            );
            // Layer B agrees: a flag left on after normalization still blocks unless available.
            let still_blocking = concurrent_index_blocking(&normalized, &caps, &inputs);
            let any_unknown_kept =
                normalized.iter().any(|index| index.concurrently == Some(true) && invalidated.contains(&index.id));
            assert_eq!(still_blocking, any_unknown_kept, "{label}");
        } else {
            assert_eq!(normalized, indexes, "{label}: no-op without concurrent builds");
            assert!(invalidated.is_empty(), "{label}");
            assert!(!concurrent_index_blocking(&indexes, &caps, &inputs), "{label}: never blocks");
        }
    }

    // QT:21, :43-47.
    assert_eq!(section["timeoutFloorSecs"].as_u64(), Some(CONCURRENT_INDEX_QUERY_TIMEOUT_SECS));
    let timeouts = arr(&section["timeouts"]);
    assert!(!timeouts.is_empty());
    for case in timeouts {
        let configured = case["configured"].as_u64().expect("configured");
        let has = case["hasConcurrentIndexBuild"].as_bool().expect("has");
        assert_eq!(
            query_timeout_secs_for_concurrent_index(configured, has),
            case["result"].as_u64().unwrap(),
            "{case}"
        );
    }
}
