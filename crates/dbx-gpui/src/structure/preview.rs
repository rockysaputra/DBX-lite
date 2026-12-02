//! The SQL preview service: routing, builder options and the statement list
//! (`TableStructureEditor.vue:145`, `:190-215`, `:1632-1789`; "TSE").
//!
//! [`route`] decides what the preview shows; [`run_preview`] builds it. The pure core builders run
//! synchronously; only the native-SQLite rebuild preview needs the connection pool, so it goes
//! through a [`StructurePreviewBackend`]. Staleness (Review Focus 3) is the caller's: it takes an id
//! from a `metadata::Sequencer` before awaiting [`run_preview`] and drops the result unless that id
//! is still current (TSE:1686, :1755).

use dbx_core::models::connection::DatabaseType;
use dbx_core::table_structure_sql::{
    build_create_table_sql, build_table_owner_change_sql, build_table_structure_change_sql,
    SqliteTableStructurePreview, TableOwnerChangeSqlOptions, TableStructureSqlOptions, TableStructureSqlResult,
};
use futures::future::LocalBoxFuture;

use super::capabilities::{AlterStrategy, StructureCaps};
use super::concurrent::{concurrent_index_blocking, ConcurrentInputs};
use super::draft::{
    has_existing_column_type_change, is_js_space, js_trim, sanitize_structure_indexes_for_capabilities, to_sql_columns,
    to_sql_foreign_keys, to_sql_indexes, to_sql_triggers, ChangeContext, ColumnExtra, PendingContext,
    StructureDraftState,
};
use super::metadata::StructureTarget;
use super::mysql::{
    build_mysql_auto_increment_counter_statement, mysql_table_engine_sql_option, MysqlAutoIncrementCounterDraft,
    MysqlTableEngineDraft,
};
use crate::editor::hover_sql::omit_ddl_identifier_quotes;
use crate::query::rules::statement_ranges;
use crate::sql_format::dialect::dialect_for_db_type;

/// The blocking warning of both concurrent layers (TSE:1692, :3503).
pub const CONCURRENT_UNAVAILABLE_KEY: &str = "structureEditor.concurrentUnavailableBlocksSave";
/// An edited DDL script mixed with structure edits (TSE:1704).
pub const DDL_CONFLICT_KEY: &str = "structureEditor.ddlEditConflictsWithStructure";

/// A warning shown under the preview; `Key` is translated by the UI, `Text` is core text shown as-is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StructureWarning {
    Key(&'static str),
    Text(String),
}

/// The DDL tab's text: `content` is the loaded DDL (`ddlContent`), `draft` the user's edit
/// (`ddlDraft`, `None` = untouched; TSE:176, :188).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DdlEdit {
    pub content: String,
    pub draft: Option<String>,
}

impl DdlEdit {
    /// `ddlDirty` (TSE:196): an edit whose trimmed text differs from the loaded DDL.
    pub fn is_dirty(&self) -> bool {
        self.draft.as_deref().is_some_and(|draft| js_trim(draft) != js_trim(&self.content))
    }

    /// `ddlEditingEnabled` (TSE:195): an existing table whose DDL loaded.
    pub fn editing_enabled(&self, create_mode: bool) -> bool {
        !create_mode && !js_trim(&self.content).is_empty()
    }

    /// `ddlDraftStatements` (TSE:208-214): the edit split like the SQL editor splits it, trimmed,
    /// blanks dropped.
    pub fn statements(&self, db: Option<DatabaseType>) -> Vec<String> {
        let Some(script) = self.draft.as_deref().filter(|script| !script.is_empty()) else {
            return Vec::new();
        };
        statement_ranges(script, db)
            .into_iter()
            .map(|range| js_trim(&range.sql).to_string())
            .filter(|statement| !statement.is_empty())
            .collect()
    }
}

/// Everything the preview reads from the editor (the TSE refs named in each field's use).
pub struct PreviewInput<'a> {
    pub target: &'a StructureTarget,
    pub state: &'a StructureDraftState,
    pub caps: &'a StructureCaps,
    pub show_extended_properties: bool,
    pub ddl: &'a DdlEdit,
    pub concurrent: ConcurrentInputs,
    /// The engine draft; `None` reads the state's `mysql_table_engine` / `original_mysql_table_engine`.
    pub engine: Option<&'a MysqlTableEngineDraft>,
    pub engine_supported: bool,
    pub engine_loading: bool,
    pub engine_load_error: bool,
    pub can_build_mysql_auto_increment: bool,
    pub table_collation: Option<&'a str>,
    pub generate_sql_quote_identifiers: bool,
    /// `hydratingRestoredDraft || needsColumnDraftMetadataHydration()` (TSE:1652).
    pub hydrating: bool,
    /// `secondaryMetadataLoading` (TSE:1653).
    pub secondary_loading: bool,
}

/// What the preview shows (TSE:1632-1734).
#[derive(Clone, Debug, PartialEq)]
pub enum PreviewRoute {
    /// Wait: the caller keeps its previous result, stays pending and re-routes when the
    /// hydration or the secondary metadata finishes (TSE:1651-1657, :4125).
    Deferred,
    /// No change: no statements, no warnings (TSE:1639-1645, :1710-1716).
    Empty,
    /// A gate refused: no statements and one warning key (TSE:1687, :1702-1704, :1721).
    Blocked,
    /// The edited DDL script, split into statements (TSE:1698-1708).
    DdlScript,
    Create,
    Alter,
    SqliteRebuild,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PreviewResult {
    pub statements: Vec<String>,
    pub warnings: Vec<StructureWarning>,
    /// The revision a native-SQLite rebuild must apply against (TSE:1760).
    pub sqlite_schema_revision: Option<String>,
}

fn create_mode(input: &PreviewInput) -> bool {
    input.target.is_create_mode()
}

/// `supportsTableOwner` (TSE:1142).
fn supports_table_owner(input: &PreviewInput) -> bool {
    !create_mode(input) && input.target.db_type == Some(DatabaseType::Postgres)
}

/// `hasPendingStructureChanges` (TSE:1514) with the editor's context.
fn has_pending_changes(input: &PreviewInput) -> bool {
    input.state.has_pending_changes(&PendingContext {
        change: ChangeContext {
            db: input.target.db_type,
            connection_db: input.target.connection_db_type,
            show_extended_properties: input.show_extended_properties,
        },
        can_build_mysql_auto_increment: input.can_build_mysql_auto_increment,
        supports_table_owner: supports_table_owner(input),
    })
}

/// `hasSqliteTypeChange` (TSE:1120-1121).
fn has_sqlite_type_change(input: &PreviewInput) -> bool {
    !create_mode(input)
        && input.caps.caps.alter_strategy == AlterStrategy::SqliteRebuild
        && has_existing_column_type_change(&input.state.columns)
}

/// `structureChangeOptions` (TSE:1664-1683): extended properties stripped when hidden (`:1672`),
/// INCLUDE columns sanitized (`:1673`), the engine only when supported and loaded (`:1678`), the
/// GaussDB M profile flag (`:1681`).
pub fn structure_change_options(input: &PreviewInput) -> TableStructureSqlOptions {
    let target = input.target;
    let state = input.state;
    let create = create_mode(input);
    let columns = if input.show_extended_properties {
        to_sql_columns(&state.columns)
    } else {
        let stripped: Vec<_> = state
            .columns
            .iter()
            .cloned()
            .map(|mut column| {
                column.extra = ColumnExtra::default();
                column
            })
            .collect();
        to_sql_columns(&stripped)
    };
    let state_engine;
    let engine = match input.engine {
        Some(engine) => engine,
        None => {
            state_engine = MysqlTableEngineDraft {
                value: state.mysql_table_engine.clone(),
                original_value: state.original_mysql_table_engine.clone(),
            };
            &state_engine
        }
    };
    TableStructureSqlOptions {
        database_type: target.db_type,
        driver_profile: target.driver_profile.clone(),
        schema: target.schema.clone(),
        table_name: if create { js_trim(&state.new_table_name).to_string() } else { target.table_name.clone() },
        columns,
        indexes: to_sql_indexes(&sanitize_structure_indexes_for_capabilities(state.indexes.clone(), &input.caps.caps)),
        foreign_keys: to_sql_foreign_keys(&state.foreign_keys),
        triggers: to_sql_triggers(&state.triggers),
        table_comment: Some(state.table_comment.clone()),
        original_table_comment: (!create).then(|| state.original_table_comment.clone()),
        mysql_engine: mysql_table_engine_sql_option(
            engine,
            create,
            input.engine_supported && !input.engine_loading && !input.engine_load_error,
        ),
        table_collation: input.table_collation.filter(|collation| !collation.is_empty()).map(str::to_string),
        partitioned: input.concurrent.is_partitioned_parent,
        is_gaussdb_m_mode: target
            .driver_profile
            .as_deref()
            .is_some_and(|profile| profile.to_lowercase() == "gaussdb-m"),
    }
}

/// The route, in Vue's order: `scheduleSqlPreviewRefresh` (TSE:1639-1657) then
/// `refreshSqlPreview` (TSE:1687-1734).
/// - nothing pending and the DDL clean: `Empty` (`:1639`);
/// - hydrating, or secondary metadata loading in edit mode, unless the DDL is dirty: `Deferred`;
/// - an invalidated availability: `Blocked` (`:1687`);
/// - a dirty DDL: `Blocked` (the conflict) when structure changes are pending, else `DdlScript`;
/// - a stale `concurrently` flag (layer B): `Blocked` (`:1721`);
/// - otherwise `Create`, `SqliteRebuild` or `Alter` (`:1734`).
pub fn route(input: &PreviewInput) -> PreviewRoute {
    let ddl_dirty = input.ddl.is_dirty();
    let pending = has_pending_changes(input);
    if !pending && !ddl_dirty {
        return PreviewRoute::Empty;
    }
    if !ddl_dirty && (input.hydrating || (!create_mode(input) && input.secondary_loading)) {
        return PreviewRoute::Deferred;
    }
    if input.concurrent.availability_invalidated {
        return PreviewRoute::Blocked;
    }
    if ddl_dirty {
        return if pending { PreviewRoute::Blocked } else { PreviewRoute::DdlScript };
    }
    if concurrent_index_blocking(&input.state.indexes, &input.caps.caps, &input.concurrent) {
        return PreviewRoute::Blocked;
    }
    if create_mode(input) {
        PreviewRoute::Create
    } else if has_sqlite_type_change(input) {
        PreviewRoute::SqliteRebuild
    } else {
        PreviewRoute::Alter
    }
}

/// The native-SQLite rebuild preview (`api.previewSqliteTableStructureChange`), which needs the
/// connection pool. The future does no work until polled.
pub trait StructurePreviewBackend: 'static {
    fn preview_sqlite(
        &self,
        t: &StructureTarget,
        options: TableStructureSqlOptions,
    ) -> LocalBoxFuture<'static, Result<SqliteTableStructurePreview, String>>;
}

fn blocked(key: &'static str) -> PreviewResult {
    PreviewResult { warnings: vec![StructureWarning::Key(key)], ..PreviewResult::default() }
}

fn error_result(message: String) -> PreviewResult {
    PreviewResult { warnings: vec![StructureWarning::Text(message)], ..PreviewResult::default() }
}

/// `refreshSqlPreview` (TSE:1685-1772). `Deferred` and `Empty` give an empty result (a deferred
/// caller keeps its previous one). The builder result is followed by the owner statement
/// (PostgreSQL edit mode, `:1735-1742`) and the MySQL auto-increment statement (`:1744-1753`);
/// any builder `Err` becomes `[Text(msg)]` with no statements (`:1761-1765`). Unless the quote
/// setting is on or the route is `SqliteRebuild`, each statement goes through
/// `omit_ddl_identifier_quotes` for the database's format dialect (`:1757-1758`).
pub async fn run_preview(input: &PreviewInput<'_>, backend: &dyn StructurePreviewBackend) -> PreviewResult {
    let route = route(input);
    let db = input.target.db_type;
    match route {
        PreviewRoute::Deferred | PreviewRoute::Empty => return PreviewResult::default(),
        PreviewRoute::Blocked => {
            let conflict = !input.concurrent.availability_invalidated && input.ddl.is_dirty();
            return blocked(if conflict { DDL_CONFLICT_KEY } else { CONCURRENT_UNAVAILABLE_KEY });
        }
        PreviewRoute::DdlScript => {
            return PreviewResult { statements: input.ddl.statements(db), ..PreviewResult::default() };
        }
        PreviewRoute::Create | PreviewRoute::Alter | PreviewRoute::SqliteRebuild => {}
    }

    let options = structure_change_options(input);
    let main = match route {
        PreviewRoute::Create => Ok((build_create_table_sql(options), None)),
        PreviewRoute::SqliteRebuild => backend.preview_sqlite(input.target, options).await.map(|preview| {
            let revision = Some(preview.schema_revision);
            (TableStructureSqlResult { statements: preview.statements, warnings: preview.warnings }, revision)
        }),
        _ => Ok((build_table_structure_change_sql(options), None)),
    };
    let (result, sqlite_schema_revision) = match main {
        Ok(main) => main,
        Err(message) => return error_result(message),
    };

    let target = input.target;
    let owner = if supports_table_owner(input) {
        build_table_owner_change_sql(TableOwnerChangeSqlOptions {
            database_type: db,
            schema: Some(target.metadata_schema.clone()),
            table_name: target.table_name.clone(),
            owner: input.state.table_owner.clone(),
            original_owner: input.state.original_table_owner.clone(),
        })
    } else {
        TableStructureSqlResult { statements: Vec::new(), warnings: Vec::new() }
    };
    let auto_increment_schema =
        target.schema.as_deref().filter(|schema| !schema.is_empty()).unwrap_or(target.database.as_str());
    let auto_increment = match build_mysql_auto_increment_counter_statement(
        input.can_build_mysql_auto_increment,
        &MysqlAutoIncrementCounterDraft {
            value: input.state.mysql_auto_increment_value.clone(),
            original_value: input.state.original_mysql_auto_increment_value.clone(),
        },
        db,
        target.driver_profile.as_deref(),
        Some(auto_increment_schema),
        &target.table_name,
    ) {
        Ok(statement) => statement,
        Err(message) => return error_result(message),
    };

    let statements = result.statements.into_iter().chain(owner.statements).chain(auto_increment);
    let statements: Vec<String> = if input.generate_sql_quote_identifiers || route == PreviewRoute::SqliteRebuild {
        statements.collect()
    } else {
        let dialect = dialect_for_db_type(db.map(|db| db.as_str())).as_str();
        statements.map(|statement| omit_ddl_identifier_quotes(&statement, dialect)).collect()
    };
    PreviewResult {
        statements,
        warnings: result.warnings.into_iter().chain(owner.warnings).map(StructureWarning::Text).collect(),
        sqlite_schema_revision,
    }
}

/// `previewSqlText` (TSE:145) = `joinSqlStatementsForScript` (`sqlBatchScript.ts:9-12`): SQL Server
/// statements are right-trimmed and separated by `GO` lines, everything else joins with newlines.
pub fn preview_sql_text(statements: &[String], db: Option<DatabaseType>) -> String {
    if db != Some(DatabaseType::SqlServer) {
        return statements.join("\n");
    }
    statements.iter().map(|statement| statement.trim_end_matches(is_js_space)).collect::<Vec<_>>().join("\nGO\n")
}

/// What `canApply` reads (TSE:1774-1789). `statements` and `warnings` are the preview's counts;
/// `sqlite_revision`, `connection_id`, `new_table_name` (trimmed) and `table_name` are "non-empty".
pub struct CanApplyInput {
    pub loading: bool,
    pub saving: bool,
    pub post_save_refreshing: bool,
    pub secondary_loading: bool,
    pub engine_loading: bool,
    pub preview_loading: bool,
    pub preview_pending: bool,
    pub statements: usize,
    pub warnings: usize,
    pub availability_invalidated: bool,
    pub sqlite_type_change: bool,
    pub sqlite_revision: bool,
    pub connection_id: bool,
    pub create_mode: bool,
    pub new_table_name: bool,
    pub table_name: bool,
}

/// `canApply` (TSE:1774-1789): a SQLite type change also needs its schema revision (`:1786`).
pub fn can_apply(i: &CanApplyInput) -> bool {
    !i.loading
        && !i.saving
        && !i.post_save_refreshing
        && !i.secondary_loading
        && !i.engine_loading
        && !i.preview_loading
        && !i.preview_pending
        && i.statements > 0
        && i.warnings == 0
        && !i.availability_invalidated
        && (!i.sqlite_type_change || i.sqlite_revision)
        && i.connection_id
        && if i.create_mode { i.new_table_name } else { i.table_name }
}
