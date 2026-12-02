//! Query-result editability (P2.6 Task 5): after a run, `analyzeQueryMetadataInBackground`
//! (`QS:5434-5454`) analyses the statement (`analyze_editable_query_editability`,
//! `sql_editability.rs:131`), loads each source table's metadata through the shared
//! [`TableMetaCache`] at the target `resolveEditableSourceMetadataTarget` names (`QS:4844-4904`), and
//! builds the patch (`query_meta_patch`, Task 1). The grid gets the save target or the read-only
//! reason, and the header metadata (closing P2.5 R6).
//!
//! The analysis and the patch run on `services::runtime()`; the metadata loads run there through
//! the cache. The pane applies an answer only when it is the latest run for that grid and the
//! grid still shows the analysed rows (a stale run's patch is dropped).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::sql_editability::{analyze_editable_query_editability, EditableQueryInfo, EditableQuerySource};
use futures::future::BoxFuture;

use crate::grid::edit::EditTarget;
use crate::table_data::{query_meta_patch, QueryMetaPatch, TableMeta, TableMetaRequest};

/// The query tab a result came from: what `resolveEditableSourceMetadataTarget` reads of `tab` and
/// of the connection.
#[derive(Clone, Debug, Default)]
pub struct QueryEditContext {
    pub connection_id: String,
    /// `executionDatabase` (`tab.database`).
    pub database: String,
    /// `tab.schema`.
    pub schema: Option<String>,
    pub config: Option<ConnectionConfig>,
    /// `connectionStore.connectionIdentifierQuote(connectionId)` (`UE:1528`): filled by the pane
    /// right before the save target is made (`identifier_quote::resolve_identifier_quote`).
    pub identifier_quote: Option<String>,
}

/// `ORACLE_LIKE_METADATA_TYPES`: schema-less sources resolve to the login's schema.
const ORACLE_LIKE_METADATA_TYPES: &[&str] = &["oracle", "dameng", "oceanbase-oracle"];
/// `UPPERCASE_FOLDED_METADATA_TYPES` (`QS:102-113`).
const UPPERCASE_FOLDED_METADATA_TYPES: &[&str] = &["oracle", "dameng", "oceanbase-oracle", "saphana"];

fn non_empty(value: Option<&str>) -> Option<String> {
    value.map(str::trim).filter(|value| !value.is_empty()).map(str::to_owned)
}

/// `resolveEditableSourceMetadataTarget` (`QS:4844-4904`): the metadata request of a (folded)
/// source and the schema its writes name (`writeSchema`).
pub fn metadata_request(
    source: &EditableQuerySource,
    ctx: &QueryEditContext,
    db: Option<DatabaseType>,
) -> (TableMetaRequest, Option<String>) {
    let db_name = db.map(DatabaseType::as_str).unwrap_or("");
    let config = ctx.config.as_ref();
    let sqlserver = db_name == "sqlserver";
    let tree_mode = config.is_some_and(crate::sidebar::tables::uses_database_object_tree_mode);
    let qualified_database = if sqlserver {
        non_empty(source.catalog.as_deref())
    } else if tree_mode {
        non_empty(source.schema.as_deref())
    } else {
        None
    };
    let database = qualified_database
        .or_else(|| non_empty(Some(&ctx.database)))
        .or_else(|| non_empty(config.and_then(|config| config.database.as_deref())))
        .unwrap_or_default();
    let source_schema = non_empty(source.schema.as_deref());
    let tab_schema = non_empty(ctx.schema.as_deref());
    let schema =
        source_schema.clone().or_else(|| if sqlserver { None } else { tab_schema.clone() }).unwrap_or_default();
    let no_schema = source_schema.is_none() && tab_schema.is_none();
    let agent_search_path = matches!(db_name, "vastbase" | "kingbase") && no_schema;
    let current_postgres = matches!(db_name, "postgres" | "kwdb") && no_schema;
    let resolved = if (sqlserver && source_schema.is_none())
        || (ORACLE_LIKE_METADATA_TYPES.contains(&db_name) && schema.is_empty())
        || agent_search_path
        || current_postgres
    {
        String::new()
    } else if sqlserver {
        // `metadataSchemaForConnection`: SQL Server falls back to `dbo`.
        if schema.is_empty() {
            "dbo".to_owned()
        } else {
            schema
        }
    } else {
        match config {
            Some(config) => crate::sidebar::children::object_tree_query_schema(config, &database, Some(&schema)),
            None => schema,
        }
    };
    // `normalizeUppercaseFoldedMetadataIdentifier` for the resolved schema.
    let resolved =
        if UPPERCASE_FOLDED_METADATA_TYPES.contains(&db_name) && !(source_schema.is_some() && source.schema_quoted) {
            resolved.to_uppercase()
        } else {
            resolved
        };
    let write_schema = if sqlserver && source_schema.is_none() { None } else { non_empty(Some(&resolved)) };
    let request = TableMetaRequest {
        connection_id: ctx.connection_id.clone(),
        database,
        schema: resolved,
        table_name: source.table_name.clone(),
        table_type: None,
        db_type: db,
        driver_profile: config
            .and_then(|config| config.driver_profile.clone())
            .or_else(|| config.map(|config| config.db_type.as_str().to_owned())),
        catalog: source.catalog.clone(),
    };
    (request, write_schema)
}

/// Loads one table's metadata (the cache in the app, a fake in tests).
pub type MetaLoader = Arc<dyn Fn(TableMetaRequest) -> BoxFuture<'static, Result<Arc<TableMeta>, String>> + Send + Sync>;

/// `buildQueryMetadataPatch` with its loads: the analysis of `sql`, then the metadata of each
/// source, then the patch. Runs the CPU work on `services::runtime()`.
pub async fn query_edit_patch(
    sql: String,
    columns: Vec<String>,
    db: Option<DatabaseType>,
    ctx: QueryEditContext,
    load: MetaLoader,
) -> QueryMetaPatch {
    let Ok(runtime) = crate::services::runtime() else { return QueryMetaPatch::default() };
    if columns.is_empty() {
        return QueryMetaPatch::default();
    }
    let Ok(editability) = runtime.spawn(async move { analyze_editable_query_editability(&sql) }).await else {
        return QueryMetaPatch::default();
    };
    let editability = Arc::new(editability);
    let columns = Arc::new(columns);
    let mut loaded: HashMap<String, Option<Arc<TableMeta>>> = HashMap::new();
    // One load per source; a join has a handful.
    for _ in 0..16 {
        let (editability, columns, snapshot, ctx_run) =
            (editability.clone(), columns.clone(), loaded.clone(), ctx.clone());
        let step = runtime.spawn(async move {
            let missing: RefCell<Option<(TableMetaRequest, Option<String>)>> = RefCell::new(None);
            let lookup = |source: &EditableQuerySource| -> Option<Arc<TableMeta>> {
                let (request, write_schema) = metadata_request(source, &ctx_run, db);
                match snapshot.get(&request.scope_key()) {
                    Some(meta) => meta.clone().map(|meta| with_write_target(&meta, &request, write_schema)),
                    None => {
                        missing.borrow_mut().get_or_insert((request, write_schema));
                        None
                    }
                }
            };
            let patch = query_meta_patch(&editability, &columns, &lookup, db);
            (patch, missing.into_inner())
        });
        let Ok((patch, missing)) = step.await else { return QueryMetaPatch::default() };
        let Some((request, _)) = missing else { return patch };
        let key = request.scope_key();
        let answer = load(request).await.ok();
        loaded.insert(key, answer);
    }
    QueryMetaPatch::default()
}

/// `loadedEditableSourceFromMetadata` (`QS:4906-4922`): the save target is the request's database
/// and catalog with the write schema.
fn with_write_target(
    meta: &Arc<TableMeta>,
    request: &TableMetaRequest,
    write_schema: Option<String>,
) -> Arc<TableMeta> {
    if meta.database == request.database && meta.schema == write_schema && meta.catalog == request.catalog {
        return meta.clone();
    }
    let mut meta = (**meta).clone();
    meta.database = request.database.clone();
    meta.schema = write_schema;
    meta.catalog = request.catalog.clone();
    Arc::new(meta)
}

/// `:allow-insert-rows` / `:allow-delete-rows` of a query result (`CA:1911-1912`).
pub fn allow_insert_delete(analysis: Option<&EditableQueryInfo>) -> (bool, bool) {
    let allow_both = analysis.is_none_or(|analysis| analysis.allow_insert_delete != Some(false));
    let insert = analysis.and_then(|analysis| analysis.allow_insert).unwrap_or(allow_both);
    (insert, allow_both)
}

/// The grid's save target from a patch (`:editable="!!activeTab.queryAnalysis"`, `CA:1900`).
pub fn edit_target(
    patch: &QueryMetaPatch,
    columns: &[String],
    db: Option<DatabaseType>,
    ctx: &QueryEditContext,
) -> Option<EditTarget> {
    if !patch.editable() {
        return None;
    }
    let meta = patch.table_meta.clone()?;
    let (insert, delete) = allow_insert_delete(patch.analysis.as_ref());
    Some(EditTarget::new(
        meta,
        db,
        ctx.config.as_ref().and_then(|config| config.driver_profile.clone()),
        ctx.identifier_quote.clone(),
        ctx.connection_id.clone(),
        columns,
        patch.source_columns.clone(),
        insert,
        delete,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbx_core::db::ColumnInfo;
    use dbx_core::sql_editability::QueryEditabilityReason;
    use futures::FutureExt as _;
    use serde_json::json;

    fn column(name: &str, data_type: &str, primary: bool, comment: Option<&str>) -> ColumnInfo {
        serde_json::from_value(json!({
            "name": name, "data_type": data_type, "is_nullable": !primary, "column_default": null,
            "is_primary_key": primary, "extra": null, "comment": comment, "numeric_precision": null,
            "numeric_scale": null, "character_maximum_length": null,
        }))
        .expect("column")
    }

    fn users() -> Arc<TableMeta> {
        Arc::new(TableMeta {
            catalog: None,
            database: "main".into(),
            schema: Some("main".into()),
            table_name: "users".into(),
            table_type: "TABLE".into(),
            columns: vec![
                column("id", "INTEGER", true, Some("the key")),
                column("name", "TEXT", false, Some("who")),
                column("email", "TEXT", false, None),
            ],
            indexes: Vec::new(),
            primary_keys: vec!["id".into()],
        })
    }

    fn orders() -> Arc<TableMeta> {
        Arc::new(TableMeta {
            table_name: "orders".into(),
            columns: vec![column("id", "INTEGER", true, None), column("user_id", "INTEGER", false, None)],
            ..(*users()).clone()
        })
    }

    fn loader() -> MetaLoader {
        Arc::new(|request: TableMetaRequest| {
            let meta = match request.table_name.as_str() {
                "users" => Ok(users()),
                "orders" => Ok(orders()),
                _ => Err("no table".to_owned()),
            };
            async move { meta }.boxed()
        })
    }

    fn sqlite_ctx() -> QueryEditContext {
        QueryEditContext { connection_id: "c1".into(), database: "main".into(), ..Default::default() }
    }

    fn patch(sql: &str, columns: &[&str]) -> QueryMetaPatch {
        let columns: Vec<String> = columns.iter().map(|c| c.to_string()).collect();
        crate::services::runtime().expect("runtime").block_on(query_edit_patch(
            sql.into(),
            columns,
            Some(DatabaseType::Sqlite),
            sqlite_ctx(),
            loader(),
        ))
    }

    #[test]
    fn query_result_simple_select_is_editable() {
        let patch = patch("SELECT id, name FROM users", &["id", "name"]);
        assert!(patch.editable(), "{:?}", patch.editability_reason);
        let target = edit_target(&patch, &["id".into(), "name".into()], Some(DatabaseType::Sqlite), &sqlite_ctx())
            .expect("editable");
        assert_eq!(target.table_meta.table_name, "users");
        assert!(target.can_edit_existing && !target.keyless);
    }

    /// `allEditableColumnsWriteable` (`queryStore.ts:5350`) only fails when the result columns cannot
    /// be matched to the select list; an alias that the result reports is mapped to its column.
    #[test]
    fn query_result_alias_reads_aliased_columns() {
        let aliased = patch("SELECT id, name AS who FROM users", &["id", "who"]);
        assert!(aliased.editable(), "{:?}", aliased.editability_reason);
        assert_eq!(aliased.source_columns, Some(vec![Some("id".to_owned()), Some("name".to_owned())]));
        // The result names a column the select list does not produce: `aliased-columns`.
        let unmatched = patch("SELECT id, name AS who FROM users", &["id", "name"]);
        assert_eq!(unmatched.editability_reason, Some(QueryEditabilityReason::AliasedColumns));
        assert!(
            edit_target(&unmatched, &["id".into(), "name".into()], Some(DatabaseType::Sqlite), &sqlite_ctx()).is_none()
        );
    }

    #[test]
    fn query_result_join_reads_complex_source() {
        let patch = patch("SELECT u.id, o.id FROM users u JOIN orders o ON o.user_id = u.id", &["id", "id"]);
        assert_eq!(patch.editability_reason, Some(QueryEditabilityReason::ComplexSource));
        assert!(!patch.editable());
    }

    #[test]
    fn query_header_meta_shows_comments_and_key_icons() {
        let patch = patch("SELECT id, name FROM users", &["id", "name"]);
        let header = patch.header_meta.expect("header metadata");
        assert_eq!(header.index_kinds.first().copied().flatten(), Some(crate::grid::IndexKind::Primary));
        assert_eq!(header.nullable, vec![Some(false), Some(true)]);
        assert_eq!(header.comments, vec!["the key".to_owned(), "who".to_owned()]);
        assert_eq!(header.full_types.len(), 2);
    }

    #[test]
    fn failed_metadata_reads_metadata_unavailable() {
        let patch = patch("SELECT id FROM missing_table", &["id"]);
        assert_eq!(patch.editability_reason, Some(QueryEditabilityReason::MetadataUnavailable));
    }

    #[test]
    fn sqlserver_unqualified_source_keeps_writes_unqualified() {
        let source = EditableQuerySource {
            key: "t".into(),
            catalog: None,
            catalog_quoted: false,
            schema: None,
            schema_quoted: false,
            table_name: "t".into(),
            table_name_quoted: false,
            alias: None,
        };
        let ctx = QueryEditContext {
            connection_id: "c".into(),
            database: "shop".into(),
            schema: Some("sales".into()),
            ..Default::default()
        };
        let (request, write) = metadata_request(&source, &ctx, Some(DatabaseType::SqlServer));
        assert_eq!((request.database.as_str(), request.schema.as_str(), write), ("shop", "", None));
        let qualified = EditableQuerySource { schema: Some("sales".into()), ..source };
        let (request, write) = metadata_request(&qualified, &ctx, Some(DatabaseType::SqlServer));
        assert_eq!((request.schema.as_str(), write.as_deref()), ("sales", Some("sales")));
    }

    #[test]
    fn insert_and_delete_follow_the_analysis() {
        assert_eq!(allow_insert_delete(None), (true, true));
    }
}
