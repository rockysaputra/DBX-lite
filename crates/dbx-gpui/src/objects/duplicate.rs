//! Duplicate Structure: the plan that copies a table's structure under a new name (P3.2 Task 4).
//!
//! | piece | Vue (`lib/database/dbAdminSql.ts`) |
//! |---|---|
//! | [`oracle_clone_object_name`] | `oracleCloneObjectName` `DA:121-131` (`ORACLE_LEGACY_IDENTIFIER_LIMIT = 30`) |
//! | [`oracle_duplicate_table_create_options`] | `oracleDuplicateTableCreateOptions` `DA:133-167` |
//! | [`build_duplicate_table_structure_plan`] | `buildDuplicateTableStructurePlan` `DA:215-277` |
//! | [`duplicate_table_structure_requires_script`] | `duplicateTableStructureRequiresScript` `DA:393-395` |
//!
//! Oracle builds a full `CREATE TABLE` script from the source's metadata through the P3.3 draft
//! builders (`structure::draft::create_*_drafts` + `to_sql_*`, ruling R5); every other type uses the
//! core one-statement copy. The Dameng branch (`DA:250-264`) is not in Lite (R5): a Dameng source would
//! take the generic path.

use std::sync::LazyLock;

use dbx_core::db;
use dbx_core::db_admin_sql::{build_duplicate_table_structure_sql, DuplicateTableStructureSqlOptions};
use dbx_core::models::connection::DatabaseType;
use dbx_core::table_structure_sql::{build_create_table_sql, TableStructureSqlOptions, TableStructureSqlResult};
use futures::future::{self, LocalBoxFuture};
use futures::FutureExt as _;
use regex::Regex;

use crate::query::executor::Executor;
use crate::services::Services;
use crate::structure::draft::{
    create_column_drafts, create_foreign_key_drafts, create_index_drafts, create_trigger_drafts, is_js_space,
    to_sql_columns, to_sql_foreign_keys, to_sql_indexes, to_sql_triggers,
};
use crate::structure::metadata::{StructureMetadataBackend, StructureTarget};
use crate::structure::runtime::CoreStructureBackend;

/// `ORACLE_LEGACY_IDENTIFIER_LIMIT` (`DA:118`).
const ORACLE_LEGACY_IDENTIFIER_LIMIT: usize = 30;

/// The source table's metadata, as the Vue `api.*` list calls give it (`DA:217-229`). The connection,
/// database and catalog are the source's own; each call names the schema and the table.
pub trait TableMetadataSource {
    fn columns(&self, schema: &str, table: &str) -> LocalBoxFuture<'static, Result<Vec<db::ColumnInfo>, String>>;
    fn indexes(&self, schema: &str, table: &str) -> LocalBoxFuture<'static, Result<Vec<db::IndexInfo>, String>>;
    fn foreign_keys(
        &self,
        schema: &str,
        table: &str,
    ) -> LocalBoxFuture<'static, Result<Vec<db::ForeignKeyInfo>, String>>;
    fn triggers(&self, schema: &str, table: &str) -> LocalBoxFuture<'static, Result<Vec<db::TriggerInfo>, String>>;
    fn table_comment(&self, schema: &str, table: &str) -> LocalBoxFuture<'static, Result<Option<String>, String>>;
}

/// The metadata calls over dbx-core for one connection, database and catalog. It reuses the structure
/// editor's backend ([`CoreStructureBackend`]): every call runs on `services::runtime()` and an error is
/// scrubbed of the connection's secrets. The Doris external-catalog branch of the Tauri commands is not
/// ported (P3.3 R11), so the catalog is carried but not read.
pub struct CoreMetadataSource {
    backend: CoreStructureBackend,
    connection_id: String,
    database: String,
    catalog: Option<String>,
}

impl CoreMetadataSource {
    pub fn new(
        services: Services,
        executor: Executor,
        connection_id: impl Into<String>,
        database: impl Into<String>,
        catalog: Option<String>,
    ) -> Self {
        Self {
            backend: CoreStructureBackend::new(services, executor),
            connection_id: connection_id.into(),
            database: database.into(),
            catalog,
        }
    }

    /// The structure target of `schema`.`table` (Vue sends `options.schema || ""`).
    fn target(&self, schema: &str, table: &str) -> StructureTarget {
        StructureTarget {
            connection_id: self.connection_id.clone(),
            database: self.database.clone(),
            catalog: self.catalog.clone(),
            schema: Some(schema.to_string()).filter(|schema| !schema.is_empty()),
            metadata_schema: schema.to_string(),
            table_name: table.to_string(),
            db_type: None,
            connection_db_type: None,
            driver_profile: None,
            product_version: None,
        }
    }
}

impl TableMetadataSource for CoreMetadataSource {
    fn columns(&self, schema: &str, table: &str) -> LocalBoxFuture<'static, Result<Vec<db::ColumnInfo>, String>> {
        self.backend.columns(&self.target(schema, table))
    }

    fn indexes(&self, schema: &str, table: &str) -> LocalBoxFuture<'static, Result<Vec<db::IndexInfo>, String>> {
        self.backend.indexes(&self.target(schema, table))
    }

    fn foreign_keys(
        &self,
        schema: &str,
        table: &str,
    ) -> LocalBoxFuture<'static, Result<Vec<db::ForeignKeyInfo>, String>> {
        self.backend.foreign_keys(&self.target(schema, table))
    }

    fn triggers(&self, schema: &str, table: &str) -> LocalBoxFuture<'static, Result<Vec<db::TriggerInfo>, String>> {
        self.backend.triggers(&self.target(schema, table))
    }

    fn table_comment(&self, schema: &str, table: &str) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        self.backend.table_comment(&self.target(schema, table))
    }
}

/// `DuplicateTableStructurePlanOptions` (`DA:91-96`) without the connection, database and catalog,
/// which the [`TableMetadataSource`] carries.
#[derive(Clone, Debug)]
pub struct DuplicatePlanOptions {
    /// `databaseTypeForNode` (the effective type, `RH:653-655`).
    pub database_type: Option<DatabaseType>,
    pub schema: Option<String>,
    pub source_name: String,
    pub target_name: String,
    /// `node.comment`; `None` makes the Oracle path load it.
    pub table_comment: Option<String>,
    pub identifier_quote: Option<String>,
    /// Columns the caller already has; the Oracle path loads them otherwise.
    pub source_columns: Option<Vec<db::ColumnInfo>>,
}

/// `DuplicateTableStructurePlan` (`DA:98-102`). Not `PartialEq`: `db::ColumnInfo` has none.
#[derive(Clone, Debug)]
pub struct DuplicatePlan {
    pub sql: String,
    pub source_columns: Option<Vec<db::ColumnInfo>>,
    pub execute_as_script: bool,
}

/// `oracleCloneObjectName` (`DA:121-131`): the target name with every run of characters outside
/// `[a-zA-Z0-9_$#]` turned into one `_`, runs of `_` collapsed, `_` trimmed at both ends, upper-cased
/// (`TABLE` when nothing is left), then cut so that `_<kind><index + 1>` fits in 30 characters.
pub fn oracle_clone_object_name(target_name: &str, kind: &str, index: usize) -> String {
    let mut normalized = String::new();
    for c in target_name.trim_matches(is_js_space).chars() {
        let kept = c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '#');
        let c = if kept { c.to_ascii_uppercase() } else { '_' };
        if c == '_' && normalized.ends_with('_') {
            continue;
        }
        normalized.push(c);
    }
    let normalized = normalized.trim_matches('_');
    let normalized = if normalized.is_empty() { "TABLE" } else { normalized };
    let suffix = format!("_{kind}{}", index + 1);
    // Every kept character is ASCII, so a byte cut is a character cut.
    let keep = ORACLE_LEGACY_IDENTIFIER_LIMIT.saturating_sub(suffix.len()).max(1).min(normalized.len());
    format!("{}{suffix}", &normalized[..keep])
}

/// `oracleDuplicateTableCreateOptions` (`DA:133-167`): the `CREATE TABLE` options of an Oracle clone.
/// The P3.3 drafts lose their `original` (everything is new); the primary index is dropped (the
/// primary key comes with the columns); indexes, foreign keys and triggers get fresh names that cannot
/// clash with the source's.
pub fn oracle_duplicate_table_create_options(
    schema: Option<&str>,
    target_name: &str,
    table_comment: Option<&str>,
    columns: &[db::ColumnInfo],
    indexes: &[db::IndexInfo],
    fks: &[db::ForeignKeyInfo],
    triggers: &[db::TriggerInfo],
) -> TableStructureSqlOptions {
    let mut column_drafts = create_column_drafts(columns, Some(DatabaseType::Oracle));
    for (index, column) in column_drafts.iter_mut().enumerate() {
        column.id = format!("clone:column:{index}");
        column.original = None;
        column.original_position = None;
    }
    let mut index_drafts: Vec<_> = create_index_drafts(indexes).into_iter().filter(|index| !index.is_primary).collect();
    for (position, index) in index_drafts.iter_mut().enumerate() {
        index.id = format!("clone:index:{position}");
        index.name = oracle_clone_object_name(target_name, "IDX", position);
        index.name_edited = Some(true);
        index.original = None;
    }
    let mut fk_drafts = create_foreign_key_drafts(fks);
    for (index, foreign_key) in fk_drafts.iter_mut().enumerate() {
        foreign_key.id = format!("clone:foreign-key:{index}");
        foreign_key.name = oracle_clone_object_name(target_name, "FK", index);
        foreign_key.original = None;
    }
    let mut trigger_drafts = create_trigger_drafts(triggers);
    for (index, trigger) in trigger_drafts.iter_mut().enumerate() {
        trigger.id = format!("clone:trigger:{index}");
        trigger.name = oracle_clone_object_name(target_name, "TRG", index);
        trigger.original = None;
    }
    TableStructureSqlOptions {
        database_type: Some(DatabaseType::Oracle),
        driver_profile: None,
        // `options.schema || undefined`, `options.tableComment || undefined`.
        schema: schema.filter(|schema| !schema.is_empty()).map(str::to_string),
        table_name: target_name.to_string(),
        columns: to_sql_columns(&column_drafts),
        indexes: to_sql_indexes(&index_drafts),
        foreign_keys: to_sql_foreign_keys(&fk_drafts),
        triggers: to_sql_triggers(&trigger_drafts),
        table_comment: table_comment.filter(|comment| !comment.is_empty()).map(str::to_string),
        original_table_comment: None,
        mysql_engine: None,
        table_collation: None,
        partitioned: false,
        is_gaussdb_m_mode: false,
    }
}

/// `duplicateTableStructureRequiresScript` (`DA:393-395`): the copy carries `COMMENT ON TABLE/COLUMN`
/// statements after the first one, so it runs as a script.
pub fn duplicate_table_structure_requires_script(sql: &str) -> bool {
    static COMMENT_STATEMENT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i);\s*\n\s*COMMENT ON (?:TABLE|COLUMN)\b").expect("valid regex"));
    COMMENT_STATEMENT.is_match(sql)
}

/// `buildDuplicateTableStructurePlan` (`DA:215-277`).
///
/// - **Oracle:** loads the columns (unless given), indexes, foreign keys and triggers, and the table
///   comment when none is given (a failure there is only a warning: the clone goes on without it), then
///   builds the `CREATE TABLE` script. A builder warning, or no statement at all, is the error.
/// - **Anything else:** the core one-statement copy, with no column comments; it runs as a script when
///   it carries comment statements.
pub async fn build_duplicate_table_structure_plan(
    options: DuplicatePlanOptions,
    metadata: &dyn TableMetadataSource,
) -> Result<DuplicatePlan, String> {
    build_plan_with(options, metadata, &build_create_table_sql).await
}

/// [`build_duplicate_table_structure_plan`] with the `CREATE TABLE` builder given (`api.buildCreateTableSql`;
/// the tests answer it as the Vue spec mocks it).
async fn build_plan_with(
    options: DuplicatePlanOptions,
    metadata: &dyn TableMetadataSource,
    create_table: &dyn Fn(TableStructureSqlOptions) -> TableStructureSqlResult,
) -> Result<DuplicatePlan, String> {
    if options.database_type == Some(DatabaseType::Oracle) {
        let schema = options.schema.clone().unwrap_or_default();
        let source = options.source_name.as_str();
        let columns = match options.source_columns.clone() {
            Some(columns) => future::ready(Ok(columns)).boxed_local(),
            None => metadata.columns(&schema, source),
        };
        let table_comment = match options.table_comment.clone() {
            Some(comment) => future::ready(Ok(Some(comment))).boxed_local(),
            None => {
                let comment = metadata.table_comment(&schema, source);
                let source = source.to_string();
                async move {
                    Ok::<_, String>(comment.await.unwrap_or_else(|_| {
                        // `console.warn` (`DA:222-224`); the message may carry server text, so it is not printed.
                        if std::env::var_os("DBX_GPUI_DEBUG").is_some() {
                            eprintln!("Failed to load Oracle table comment for table clone: {source}");
                        }
                        None
                    }))
                }
                .boxed_local()
            }
        };
        let (columns, indexes, foreign_keys, triggers, table_comment) = futures::try_join!(
            columns,
            metadata.indexes(&schema, source),
            metadata.foreign_keys(&schema, source),
            metadata.triggers(&schema, source),
            table_comment,
        )?;
        let result = create_table(oracle_duplicate_table_create_options(
            options.schema.as_deref(),
            &options.target_name,
            table_comment.as_deref(),
            &columns,
            &indexes,
            &foreign_keys,
            &triggers,
        ));
        if !result.warnings.is_empty() || result.statements.is_empty() {
            let message = result.warnings.join("\n");
            return Err(if message.is_empty() { "Failed to generate Oracle clone DDL.".to_string() } else { message });
        }
        return Ok(DuplicatePlan {
            sql: result.statements.join("\n"),
            source_columns: Some(columns),
            execute_as_script: true,
        });
    }

    let sql = build_duplicate_table_structure_sql(DuplicateTableStructureSqlOptions {
        database_type: options.database_type,
        schema: options.schema,
        source_name: options.source_name,
        target_name: options.target_name,
        table_comment: options.table_comment,
        column_comments: Vec::new(),
        identifier_quote: options.identifier_quote,
    });
    let execute_as_script = duplicate_table_structure_requires_script(&sql);
    Ok(DuplicatePlan { sql, source_columns: options.source_columns, execute_as_script })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use futures::executor::block_on;
    use serde_json::json;

    use super::*;

    fn from<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> T {
        serde_json::from_value(value).expect("test metadata")
    }

    /// The Vue spec's `apiMock`: canned answers, and every call recorded as `(api, schema, table)`.
    #[derive(Default)]
    struct FakeMetadata {
        calls: RefCell<Vec<(&'static str, String, String)>>,
        columns: Vec<db::ColumnInfo>,
        indexes: Vec<db::IndexInfo>,
        foreign_keys: Vec<db::ForeignKeyInfo>,
        triggers: Vec<db::TriggerInfo>,
        comment: Option<Result<Option<String>, String>>,
    }

    impl FakeMetadata {
        fn record(&self, api: &'static str, schema: &str, table: &str) {
            self.calls.borrow_mut().push((api, schema.to_string(), table.to_string()));
        }

        fn apis(&self) -> Vec<&'static str> {
            self.calls.borrow().iter().map(|(api, _, _)| *api).collect()
        }
    }

    impl TableMetadataSource for FakeMetadata {
        fn columns(&self, schema: &str, table: &str) -> LocalBoxFuture<'static, Result<Vec<db::ColumnInfo>, String>> {
            self.record("getColumns", schema, table);
            future::ready(Ok(self.columns.clone())).boxed_local()
        }

        fn indexes(&self, schema: &str, table: &str) -> LocalBoxFuture<'static, Result<Vec<db::IndexInfo>, String>> {
            self.record("listIndexes", schema, table);
            future::ready(Ok(self.indexes.clone())).boxed_local()
        }

        fn foreign_keys(
            &self,
            schema: &str,
            table: &str,
        ) -> LocalBoxFuture<'static, Result<Vec<db::ForeignKeyInfo>, String>> {
            self.record("listForeignKeys", schema, table);
            future::ready(Ok(self.foreign_keys.clone())).boxed_local()
        }

        fn triggers(&self, schema: &str, table: &str) -> LocalBoxFuture<'static, Result<Vec<db::TriggerInfo>, String>> {
            self.record("listTriggers", schema, table);
            future::ready(Ok(self.triggers.clone())).boxed_local()
        }

        fn table_comment(&self, schema: &str, table: &str) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
            self.record("getTableComment", schema, table);
            future::ready(self.comment.clone().unwrap_or(Ok(None))).boxed_local()
        }
    }

    fn options(database_type: DatabaseType, schema: &str, source: &str, target: &str) -> DuplicatePlanOptions {
        DuplicatePlanOptions {
            database_type: Some(database_type),
            schema: Some(schema.to_string()),
            source_name: source.to_string(),
            target_name: target.to_string(),
            table_comment: None,
            identifier_quote: None,
            source_columns: None,
        }
    }

    /// The spec's `buildCreateTableSql` mock: records the options and answers `answer`.
    fn create_table_mock(
        answer: TableStructureSqlResult,
    ) -> (Rc<RefCell<Vec<TableStructureSqlOptions>>>, impl Fn(TableStructureSqlOptions) -> TableStructureSqlResult)
    {
        let seen: Rc<RefCell<Vec<TableStructureSqlOptions>>> = Rc::default();
        let sink = seen.clone();
        (seen, move |options| {
            sink.borrow_mut().push(options);
            answer.clone()
        })
    }

    fn statements(statements: &[&str]) -> TableStructureSqlResult {
        TableStructureSqlResult { statements: statements.iter().map(|s| s.to_string()).collect(), warnings: Vec::new() }
    }

    fn names(columns: &Option<Vec<db::ColumnInfo>>) -> Option<Vec<String>> {
        columns.as_ref().map(|columns| columns.iter().map(|column| column.name.clone()).collect())
    }

    /// `dbAdminSql.spec.ts:114-118`.
    #[test]
    fn detects_generated_table_and_column_comment_statements() {
        assert!(duplicate_table_structure_requires_script(
            "CREATE TABLE \"copy\" (LIKE \"source\" INCLUDING ALL);\nCOMMENT ON TABLE \"copy\" IS 'orders';"
        ));
        assert!(duplicate_table_structure_requires_script(
            "CREATE TABLE \"copy\" AS SELECT * FROM \"source\" WHERE 1=0;\nCOMMENT ON COLUMN \"copy\".\"id\" IS 'identifier';"
        ));
        // Case-insensitive, as the `/i` flag.
        assert!(duplicate_table_structure_requires_script("CREATE TABLE a LIKE b;\n  comment on table a IS 'x';"));
    }

    /// `dbAdminSql.spec.ts:120-122`.
    #[test]
    fn keeps_single_statement_structure_copies_on_the_query_path() {
        assert!(!duplicate_table_structure_requires_script("CREATE TABLE \"copy\" (LIKE \"source\" INCLUDING ALL);"));
        // A comment statement on the same line is not a generated one.
        assert!(!duplicate_table_structure_requires_script("CREATE TABLE a LIKE b; COMMENT ON TABLE a IS 'x';"));
    }

    /// `dbAdminSql.spec.ts:125-159`.
    #[test]
    fn oracle_preserves_metadata_while_assigning_non_conflicting_dependent_object_names() {
        let columns: Vec<db::ColumnInfo> = from(json!([{
            "name": "ID", "data_type": "NUMBER", "is_nullable": false, "column_default": "42",
            "is_primary_key": true, "comment": "identifier",
        }]));
        let indexes: Vec<db::IndexInfo> = from(json!([
            { "name": "PK_CUSTOMER_ORDERS", "columns": ["ID"], "is_unique": true, "is_primary": true },
            { "name": "IDX_CUSTOMER_ORDERS_ID", "columns": ["ID"], "is_unique": false, "is_primary": false },
        ]));
        let fks: Vec<db::ForeignKeyInfo> =
            from(json!([{ "name": "FK_CUSTOMER", "column": "ID", "ref_table": "CUSTOMERS", "ref_column": "ID" }]));
        let triggers: Vec<db::TriggerInfo> = from(json!([{
            "name": "TRG_CUSTOMER_ORDERS", "timing": "BEFORE EACH ROW", "event": "INSERT", "statement": "BEGIN NULL; END;",
        }]));
        let options = oracle_duplicate_table_create_options(
            Some("HR"),
            "CUSTOMER_ORDERS_ARCHIVE_COPY",
            Some("orders archive"),
            &columns,
            &indexes,
            &fks,
            &triggers,
        );

        assert_eq!(options.database_type, Some(DatabaseType::Oracle));
        assert_eq!(options.schema.as_deref(), Some("HR"));
        assert_eq!(options.table_name, "CUSTOMER_ORDERS_ARCHIVE_COPY");
        assert_eq!(options.table_comment.as_deref(), Some("orders archive"));
        let column = &options.columns[0];
        assert_eq!(column.name, "ID");
        assert_eq!(column.default_value, "42");
        assert!(column.is_primary_key);
        assert_eq!(column.comment, "identifier");
        assert!(column.original.is_none());
        assert_eq!(column.id, "clone:column:0");

        assert_eq!(options.indexes.len(), 1, "the primary index is dropped");
        let index = &options.indexes[0];
        assert!(index.name.ends_with("_IDX1"), "{}", index.name);
        assert!(index.name.chars().count() <= 30, "{}", index.name);
        assert_eq!(index.columns, ["ID"]);
        assert!(index.original.is_none());

        let foreign_key = &options.foreign_keys[0];
        assert!(foreign_key.name.ends_with("_FK1"), "{}", foreign_key.name);
        assert!(foreign_key.name.chars().count() <= 30);
        assert!(foreign_key.original.is_none());
        let trigger = &options.triggers[0];
        assert!(trigger.name.ends_with("_TRG1"), "{}", trigger.name);
        assert!(trigger.name.chars().count() <= 30);
        assert!(trigger.original.is_none());
    }

    /// `oracleCloneObjectName` on its edges: the cut, the separators and the empty fallback.
    #[test]
    fn oracle_clone_names_follow_vue() {
        assert_eq!(
            oracle_clone_object_name("CUSTOMER_ORDERS_ARCHIVE_COPY", "IDX", 0),
            "CUSTOMER_ORDERS_ARCHIVE_C_IDX1"
        );
        assert_eq!(oracle_clone_object_name("  orders copy--2 ", "FK", 1), "ORDERS_COPY_2_FK2");
        assert_eq!(oracle_clone_object_name("__a$#__", "TRG", 0), "A$#_TRG1");
        assert_eq!(oracle_clone_object_name("订单", "IDX", 0), "TABLE_IDX1");
        assert_eq!(oracle_clone_object_name("", "IDX", 9), "TABLE_IDX10");
    }

    /// `dbAdminSql.spec.ts:285-321`.
    #[test]
    fn loads_oracle_metadata_through_the_list_apis_and_builds_a_script() {
        let metadata = FakeMetadata {
            columns: from(
                json!([{ "name": "ID", "data_type": "NUMBER", "is_nullable": false, "column_default": "42", "is_primary_key": true }]),
            ),
            indexes: from(
                json!([{ "name": "IDX_ORDERS_ID", "columns": ["ID"], "is_unique": false, "is_primary": false }]),
            ),
            foreign_keys: from(json!([{
                "name": "FK_ORDERS_CUSTOMER", "column": "ID", "ref_schema": "CRM", "ref_table": "CUSTOMERS",
                "ref_column": "ID", "on_delete": "CASCADE",
            }])),
            triggers: from(
                json!([{ "name": "TRG_ORDERS", "timing": "BEFORE EACH ROW", "event": "INSERT", "statement": "BEGIN NULL; END;" }]),
            ),
            comment: Some(Ok(Some("orders".into()))),
            ..FakeMetadata::default()
        };
        let (seen, create) = create_table_mock(statements(&["CREATE TABLE ...;", "CREATE INDEX ...;"]));
        let plan =
            block_on(build_plan_with(options(DatabaseType::Oracle, "HR", "ORDERS", "ORDERS_COPY"), &metadata, &create))
                .expect("plan");

        let mut calls = metadata.calls.borrow().clone();
        calls.sort();
        let expected: Vec<(&str, String, String)> =
            ["getColumns", "getTableComment", "listForeignKeys", "listIndexes", "listTriggers"]
                .into_iter()
                .map(|api| (api, "HR".to_string(), "ORDERS".to_string()))
                .collect();
        assert_eq!(calls, expected);
        let seen = seen.borrow();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].database_type, Some(DatabaseType::Oracle));
        assert_eq!(seen[0].schema.as_deref(), Some("HR"));
        assert_eq!(seen[0].table_name, "ORDERS_COPY");
        assert_eq!(seen[0].table_comment.as_deref(), Some("orders"));
        assert_eq!(plan.sql, "CREATE TABLE ...;\nCREATE INDEX ...;");
        assert_eq!(names(&plan.source_columns), Some(vec!["ID".to_string()]));
        assert!(plan.execute_as_script);
    }

    /// R5: the Oracle options are the P3.3 drafts through `to_sql_*`, with the clone's ids, names and no
    /// `original`.
    #[test]
    fn oracle_plan_uses_p3_3_drafts_through_to_sql() {
        let metadata = FakeMetadata {
            columns: from(json!([
                { "name": "ID", "data_type": "NUMBER", "is_nullable": false, "column_default": null, "is_primary_key": true },
                { "name": "NAME", "data_type": "VARCHAR2", "is_nullable": true, "column_default": "'x'", "is_primary_key": false, "comment": "label", "character_maximum_length": 40 },
            ])),
            indexes: from(json!([
                { "name": "PK_ORDERS", "columns": ["ID"], "is_unique": true, "is_primary": true },
                { "name": "IDX_ORDERS_NAME", "columns": ["NAME"], "is_unique": true, "is_primary": false, "index_type": "normal" },
            ])),
            foreign_keys: from(json!([
                { "name": "FK_A", "column": "ID", "ref_schema": "CRM", "ref_table": "C", "ref_column": "ID" },
                { "name": "FK_A", "column": "NAME", "ref_schema": "CRM", "ref_table": "C", "ref_column": "NAME" },
            ])),
            triggers: from(
                json!([{ "name": "TRG_ORDERS", "timing": "AFTER EACH ROW", "event": "UPDATE", "statement": "BEGIN NULL; END;" }]),
            ),
            comment: Some(Ok(None)),
            ..FakeMetadata::default()
        };
        let (seen, create) = create_table_mock(statements(&["CREATE TABLE ...;"]));
        block_on(build_plan_with(options(DatabaseType::Oracle, "HR", "ORDERS", "ORDERS_COPY"), &metadata, &create))
            .expect("plan");
        let seen = seen.borrow();
        let options = &seen[0];

        let mut columns = create_column_drafts(&metadata.columns, Some(DatabaseType::Oracle));
        for (index, column) in columns.iter_mut().enumerate() {
            column.id = format!("clone:column:{index}");
            column.original = None;
            column.original_position = None;
        }
        assert_eq!(options.columns, to_sql_columns(&columns));

        let mut indexes: Vec<_> =
            create_index_drafts(&metadata.indexes).into_iter().filter(|index| !index.is_primary).collect();
        assert_eq!(indexes.len(), 1);
        indexes[0].id = "clone:index:0".into();
        indexes[0].name = "ORDERS_COPY_IDX1".into();
        indexes[0].name_edited = Some(true);
        indexes[0].original = None;
        assert_eq!(options.indexes, to_sql_indexes(&indexes));

        let mut fks = create_foreign_key_drafts(&metadata.foreign_keys);
        assert_eq!(fks.len(), 1, "the two rows of one key are one draft");
        fks[0].id = "clone:foreign-key:0".into();
        fks[0].name = "ORDERS_COPY_FK1".into();
        fks[0].original = None;
        assert_eq!(options.foreign_keys, to_sql_foreign_keys(&fks));

        let mut triggers = create_trigger_drafts(&metadata.triggers);
        triggers[0].id = "clone:trigger:0".into();
        triggers[0].name = "ORDERS_COPY_TRG1".into();
        triggers[0].original = None;
        assert_eq!(options.triggers, to_sql_triggers(&triggers));
        assert_eq!(options.table_comment, None, "a null comment stays absent");
    }

    /// `DA:233-235`: a builder warning, or no statement, fails the plan.
    #[test]
    fn oracle_builder_warnings_fail_the_plan() {
        let metadata = FakeMetadata::default();
        let warned = TableStructureSqlResult {
            statements: vec!["CREATE TABLE ...;".into()],
            warnings: vec!["a".into(), "b".into()],
        };
        let (_, create) = create_table_mock(warned);
        let error = block_on(build_plan_with(options(DatabaseType::Oracle, "HR", "T", "T2"), &metadata, &create))
            .expect_err("warnings fail");
        assert_eq!(error, "a\nb");
        let (_, create) = create_table_mock(statements(&[]));
        let error = block_on(build_plan_with(options(DatabaseType::Oracle, "HR", "T", "T2"), &metadata, &create))
            .expect_err("no statement fails");
        assert_eq!(error, "Failed to generate Oracle clone DDL.");
    }

    /// `dbAdminSql.spec.ts:409-427`.
    #[test]
    fn keeps_representative_non_dameng_clones_on_the_generic_path() {
        let metadata = FakeMetadata::default();
        let (seen, create) = create_table_mock(statements(&["unused"]));
        let plan =
            block_on(build_plan_with(options(DatabaseType::Postgres, "public", "source", "copy"), &metadata, &create))
                .expect("plan");

        let expected = build_duplicate_table_structure_sql(DuplicateTableStructureSqlOptions {
            database_type: Some(DatabaseType::Postgres),
            schema: Some("public".into()),
            source_name: "source".into(),
            target_name: "copy".into(),
            table_comment: None,
            column_comments: Vec::new(),
            identifier_quote: None,
        });
        assert!(expected.contains("(LIKE") && expected.contains("INCLUDING ALL);"), "{expected}");
        assert_eq!(plan.sql, expected);
        assert!(metadata.apis().is_empty(), "no metadata is loaded");
        assert!(seen.borrow().is_empty(), "the CREATE TABLE builder is not used");
        assert!(plan.source_columns.is_none());
        assert!(!plan.execute_as_script);
    }

    /// `dbAdminSql.spec.ts:428-446`.
    #[test]
    fn forwards_the_connection_identifier_quote() {
        let metadata = FakeMetadata::default();
        let (_, create) = create_table_mock(statements(&["unused"]));
        let mut spanner = options(DatabaseType::Spanner, "public", "source", "copy");
        spanner.identifier_quote = Some("\"".into());
        let plan = block_on(build_plan_with(spanner.clone(), &metadata, &create)).expect("plan");
        let expected = build_duplicate_table_structure_sql(DuplicateTableStructureSqlOptions {
            database_type: spanner.database_type,
            schema: spanner.schema.clone(),
            source_name: "source".into(),
            target_name: "copy".into(),
            table_comment: None,
            column_comments: Vec::new(),
            identifier_quote: Some("\"".into()),
        });
        assert_eq!(plan.sql, expected);
        assert!(plan.sql.contains("\"source\""), "{}", plan.sql);
    }

    /// A Postgres table comment adds a `COMMENT ON TABLE` statement: the plan runs as a script.
    #[test]
    fn generic_copy_with_a_table_comment_runs_as_a_script() {
        let metadata = FakeMetadata::default();
        let (_, create) = create_table_mock(statements(&["unused"]));
        let mut postgres = options(DatabaseType::Postgres, "public", "orders", "orders_copy");
        postgres.table_comment = Some("orders".into());
        let plan = block_on(build_plan_with(postgres, &metadata, &create)).expect("plan");
        assert!(plan.sql.contains("COMMENT ON TABLE"), "{}", plan.sql);
        assert!(plan.execute_as_script);
    }

    /// `dbAdminSql.spec.ts:447-472`.
    #[test]
    fn keeps_oracle_cloning_available_when_optional_table_comment_loading_fails() {
        let metadata = FakeMetadata { comment: Some(Err("not available".into())), ..FakeMetadata::default() };
        let (seen, create) = create_table_mock(statements(&["CREATE TABLE ...;"]));
        let mut oracle = options(DatabaseType::Oracle, "HR", "ORDERS", "ORDERS_COPY");
        oracle.source_columns = Some(from(json!([
            { "name": "ID", "data_type": "NUMBER", "is_nullable": false, "column_default": null, "is_primary_key": true },
        ])));
        let plan = block_on(build_plan_with(oracle, &metadata, &create)).expect("the clone goes on");

        assert_eq!(seen.borrow()[0].table_comment, None);
        assert_eq!(plan.sql, "CREATE TABLE ...;");
        assert!(!metadata.apis().contains(&"getColumns"), "the given columns are used");
        assert_eq!(metadata.apis().iter().filter(|api| **api == "getTableComment").count(), 1);
    }
}
