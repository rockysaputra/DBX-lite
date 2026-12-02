//! Query-result metadata: the single-source branch of `buildQueryMetadataPatch` (`QS:5242-5432`,
//! Ruling R2). It decides whether a query result is editable, binds result columns to the source
//! table (`querySourceColumns`), and gives the header metadata (comments, index kinds, nullable,
//! types). Joined results stay read-only with reason `complex-source` (R2, gap row owner P4), but
//! keep their per-column comments (`QS:5370-5374`).
//!
//! This works on column names only, never on row data. The caller (Task 5) loads every source's
//! [`TableMeta`] through [`super::meta::TableMetaCache`] first (`loadEditableQuerySource`), resolving
//! the metadata database and schema from the connection (`resolveEditableSourceMetadataTarget`,
//! `QS:4844-4904`), then calls [`query_meta_patch`] with a lookup over the loaded results.

use std::sync::Arc;

use dbx_core::models::connection::DatabaseType;
use dbx_core::sql_editability::{
    EditableQueryColumn, EditableQueryInfo, EditableQuerySource, QueryEditability, QueryEditabilityReason,
};

use crate::grid::HeaderMeta;

use super::capabilities::{can_insert_rows, can_use_keyless_row_predicate, DBX_ROWID_COLUMN};
use super::meta::{HeaderContext, TableMeta};

/// `UPPERCASE_FOLDED_METADATA_TYPES` (`QS:102-113`).
const UPPERCASE_FOLDED_METADATA_TYPES: &[&str] = &["oracle", "dameng", "oceanbase-oracle", "saphana"];
/// `POSTGRES_FOLDED_IDENTIFIER_TYPES` (`lib/sql/sqlAnalysis.ts:59`).
const POSTGRES_FOLDED_IDENTIFIER_TYPES: &[&str] =
    &["postgres", "redshift", "gaussdb", "highgo", "uxdb", "vastbase", "kwdb", "opengauss", "questdb"];
/// `ORACLE_FOLDED_IDENTIFIER_TYPES` (`lib/sql/sqlAnalysis.ts:60`).
const ORACLE_FOLDED_IDENTIFIER_TYPES: &[&str] = &["oracle", "dameng", "oceanbase-oracle"];

/// `QueryResultSourceColumnRef` with the source table (`QS:4765-4770`, `queryDisplaySourceColumns`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplaySourceColumn {
    pub source_key: String,
    pub source_column: String,
    pub database: String,
    pub schema: Option<String>,
    pub table_name: String,
}

/// Vue `QueryMetadataPatch` (single-source subset) plus the derived grid header metadata.
#[derive(Clone, Debug, Default)]
pub struct QueryMetaPatch {
    /// `queryEditabilityReason`; `None` with an `analysis` means editable.
    pub editability_reason: Option<QueryEditabilityReason>,
    /// `queryAnalysis`: the analysis bound to the source table's metadata (only when editable).
    pub analysis: Option<EditableQueryInfo>,
    /// `tableMeta`: the save target (also set for `no-primary-key`, `primary-key-not-returned`
    /// and `aliased-columns`, so the header still shows the table metadata).
    pub table_meta: Option<Arc<TableMeta>>,
    /// `querySourceColumns`: the source column per result column; `None` for `SELECT *`.
    pub source_columns: Option<Vec<Option<String>>>,
    /// `resultColumnComments`: per-ordinal comments (keyless or joined results only).
    pub column_comments: Option<Vec<Option<String>>>,
    /// `queryDisplaySourceColumns`.
    pub display_source_columns: Option<Vec<Option<DisplaySourceColumn>>>,
    /// The grid header metadata (`DataGrid.vue` props `tableMeta`, `sourceColumns`, `resultColumnComments`).
    pub header_meta: Option<HeaderMeta>,
}

impl QueryMetaPatch {
    /// `canEditQueryResult` precondition: an analysis and no reason.
    pub fn editable(&self) -> bool {
        self.analysis.is_some() && self.editability_reason.is_none()
    }

    fn reason(reason: Option<QueryEditabilityReason>) -> Self {
        Self { editability_reason: reason, ..Self::default() }
    }
}

fn db_name(db: Option<DatabaseType>) -> &'static str {
    db.map(DatabaseType::as_str).unwrap_or("")
}

/// `buildQueryMetadataPatch` (`QS:5242-5432`), single-source port. `load` returns the loaded
/// [`TableMeta`] of a metadata source (its table name already folded for Oracle-family
/// databases); `None` is a failed `getColumns` (`metadata-unavailable`, `QS:5423-5431`).
pub fn query_meta_patch(
    editability: &QueryEditability,
    result_columns: &[String],
    load: &dyn Fn(&EditableQuerySource) -> Option<Arc<TableMeta>>,
    db: Option<DatabaseType>,
) -> QueryMetaPatch {
    if result_columns.is_empty() {
        return QueryMetaPatch::default();
    }
    // The MySQL GROUP BY patch (`resolveAggregationQueryMetadata`) is not ported (R2): core's reason stays.
    let analysis = match (&editability.analysis, editability.editable) {
        (Some(analysis), true) => analysis,
        _ => return QueryMetaPatch::reason(editability.reason),
    };
    let db_type = db_name(db);
    let sources = editable_query_sources(analysis);
    let mut loaded: Vec<Loaded> = Vec::with_capacity(sources.len());
    for source in &sources {
        let (metadata_source, source_analysis) = metadata_target(db_type, analysis, source);
        let Some(meta) = load(&metadata_source) else {
            return QueryMetaPatch::reason(Some(QueryEditabilityReason::MetadataUnavailable));
        };
        loaded.push(Loaded { source: metadata_source, analysis: source_analysis, meta });
    }
    let all_sources: Vec<(&EditableQuerySource, &[dbx_core::db::ColumnInfo])> =
        loaded.iter().map(|entry| (&entry.source, entry.meta.columns.as_slice())).collect();

    if loaded.len() > 1 {
        // R2: joined results are read-only; keep Vue's per-ordinal comments (`QS:5374`).
        let info = result_column_info(db_type, analysis, result_columns, &loaded);
        let header = HeaderMeta {
            comments: info.comments.iter().map(|comment| comment.clone().unwrap_or_default()).collect(),
            ..HeaderMeta::default()
        };
        return QueryMetaPatch {
            editability_reason: Some(QueryEditabilityReason::ComplexSource),
            column_comments: Some(info.comments),
            display_source_columns: Some(info.mapping),
            header_meta: Some(header),
            ..QueryMetaPatch::default()
        };
    }

    let entry = &loaded[0];
    let columns = entry.meta.columns.as_slice();
    let metadata_analysis = expand_star_projection_columns_for_source(
        &bind_columns_for_source(db_type, &entry.analysis, &entry.source, columns, &all_sources),
        &entry.source,
        columns,
    );
    let primary_keys = &entry.meta.primary_keys;
    let info = result_column_info(db_type, analysis, result_columns, &loaded);
    let source_columns =
        source_columns_for_result(&metadata_analysis, result_columns, Some(&entry.source.key), db_type, primary_keys);
    let table_meta = Some(entry.meta.clone());
    let base = |reason, comments: Option<Vec<Option<String>>>, source_columns: Option<Vec<Option<String>>>| {
        let header = header_for(&entry.meta, result_columns, source_columns.as_deref(), comments.as_deref());
        QueryMetaPatch {
            editability_reason: reason,
            analysis: None,
            table_meta: table_meta.clone(),
            source_columns,
            column_comments: comments,
            display_source_columns: Some(info.mapping.clone()),
            header_meta: Some(header),
        }
    };

    if primary_keys.is_empty() && !can_use_query_keyless_row_predicate(db, &entry.meta) {
        return base(Some(QueryEditabilityReason::NoPrimaryKey), Some(info.comments.clone()), None);
    }
    let present = primary_keys_present_for_source(
        db_type,
        primary_keys,
        result_columns,
        &metadata_analysis,
        &entry.source.key,
        columns,
    );
    if !present {
        return base(Some(QueryEditabilityReason::PrimaryKeyNotReturned), None, None);
    }
    if !all_editable_columns_writeable(&metadata_analysis, result_columns, None) {
        return base(Some(QueryEditabilityReason::AliasedColumns), None, None);
    }
    let mut query_analysis = metadata_analysis;
    if query_analysis.distinct && can_insert_into_source(db, &entry.meta, source_columns.as_deref()) {
        query_analysis.allow_insert = Some(true);
    }
    let comments = primary_keys.is_empty().then(|| info.comments.clone());
    let mut patch = base(None, comments, source_columns);
    patch.analysis = Some(query_analysis);
    patch
}

/// The grid header of a query result: the table metadata over `sourceColumns`, with the ordinal
/// comments winning when Vue passes them (`DG:766-771`).
fn header_for(
    meta: &TableMeta,
    result_columns: &[String],
    source_columns: Option<&[Option<String>]>,
    comments: Option<&[Option<String>]>,
) -> HeaderMeta {
    let mut header = meta.header_meta_for(result_columns, source_columns, HeaderContext::Results);
    if let Some(comments) = comments {
        header.comments =
            (0..result_columns.len()).map(|index| comments.get(index).cloned().flatten().unwrap_or_default()).collect();
    }
    header
}

struct Loaded {
    source: EditableQuerySource,
    analysis: EditableQueryInfo,
    meta: Arc<TableMeta>,
}

/// `editableQuerySources` (`QS:597-612`).
pub fn editable_query_sources(analysis: &EditableQueryInfo) -> Vec<EditableQuerySource> {
    match &analysis.sources {
        Some(sources) if !sources.is_empty() => sources.clone(),
        _ => vec![EditableQuerySource {
            key: format!("{}:0", analysis.table_alias.as_deref().unwrap_or(&analysis.table_name)),
            catalog: analysis.catalog.clone(),
            catalog_quoted: analysis.catalog_quoted,
            schema: analysis.schema.clone(),
            schema_quoted: analysis.schema_quoted,
            table_name: analysis.table_name.clone(),
            table_name_quoted: analysis.table_name_quoted,
            alias: analysis.table_alias.clone(),
        }],
    }
}

/// `normalizeUppercaseFoldedMetadataIdentifier` (`QS:574-577`).
fn fold(db_type: &str, identifier: Option<&str>, quoted: bool) -> Option<String> {
    let identifier = identifier?;
    if identifier.is_empty() || quoted || !UPPERCASE_FOLDED_METADATA_TYPES.contains(&db_type) {
        return Some(identifier.to_owned());
    }
    Some(identifier.to_uppercase())
}

/// The connection-independent half of `resolveEditableSourceMetadataTarget` (`QS:4875-4891`):
/// the folded metadata source and `normalizeUppercaseFoldedQueryAnalysis(cloneAnalysisForSource(...))`.
fn metadata_target(
    db_type: &str,
    analysis: &EditableQueryInfo,
    source: &EditableQuerySource,
) -> (EditableQuerySource, EditableQueryInfo) {
    let source_schema = source.schema.as_deref().filter(|schema| !schema.is_empty());
    let metadata_source = EditableQuerySource {
        catalog: fold(db_type, source.catalog.as_deref(), source.catalog_quoted),
        schema: fold(db_type, source_schema, source.schema_quoted),
        table_name: fold(db_type, Some(&source.table_name), source.table_name_quoted).unwrap_or_default(),
        ..source.clone()
    };
    // `cloneAnalysisForSource` (`QS:629-642`).
    let mut cloned = EditableQueryInfo {
        catalog: metadata_source.catalog.clone(),
        catalog_quoted: metadata_source.catalog_quoted,
        schema: metadata_source.schema.clone(),
        schema_quoted: metadata_source.schema_quoted,
        table_name: metadata_source.table_name.clone(),
        table_name_quoted: metadata_source.table_name_quoted,
        table_alias: metadata_source.alias.clone(),
        editable_source_key: Some(metadata_source.key.clone()),
        ..analysis.clone()
    };
    if analysis.sources.as_ref().is_some_and(|sources| !sources.is_empty()) || analysis.distinct {
        cloned.allow_insert_delete = Some(false);
    }
    // `normalizeUppercaseFoldedQueryAnalysis` (`QS:579-595`).
    if UPPERCASE_FOLDED_METADATA_TYPES.contains(&db_type) {
        if let Some(sources) = cloned.sources.as_mut() {
            for entry in sources.iter_mut() {
                entry.schema = fold(db_type, entry.schema.as_deref(), entry.schema_quoted);
                entry.table_name = fold(db_type, Some(&entry.table_name), entry.table_name_quoted).unwrap_or_default();
            }
        }
        for column in cloned.columns.iter_mut() {
            column.source_name = fold(db_type, column.source_name.as_deref(), column.source_name_quoted);
        }
    }
    (metadata_source, cloned)
}

/// `resolveMetadataColumnName` (`lib/sql/sqlAnalysis.ts:69-95`). `quoted = None` is a result label.
pub fn resolve_metadata_column_name<'a>(
    db_type: &str,
    source_name: &str,
    quoted: Option<bool>,
    metadata_columns: &[&'a str],
) -> Option<&'a str> {
    let exact = || metadata_columns.iter().copied().find(|column| *column == source_name);
    let case_only = || {
        let lower = source_name.to_lowercase();
        let matches: Vec<&str> =
            metadata_columns.iter().copied().filter(|column| column.to_lowercase() == lower).collect();
        (matches.len() == 1).then(|| matches[0])
    };
    match quoted {
        Some(true) => exact(),
        None => {
            if let Some(found) = exact() {
                return Some(found);
            }
            if POSTGRES_FOLDED_IDENTIFIER_TYPES.contains(&db_type) || ORACLE_FOLDED_IDENTIFIER_TYPES.contains(&db_type)
            {
                return None;
            }
            case_only()
        }
        Some(false) => {
            if POSTGRES_FOLDED_IDENTIFIER_TYPES.contains(&db_type) {
                let folded = source_name.to_lowercase();
                return metadata_columns.iter().copied().find(|column| *column == folded);
            }
            if ORACLE_FOLDED_IDENTIFIER_TYPES.contains(&db_type) {
                let folded = source_name.to_uppercase();
                return metadata_columns.iter().copied().find(|column| *column == folded);
            }
            exact().or_else(case_only)
        }
    }
}

fn names(columns: &[dbx_core::db::ColumnInfo]) -> Vec<&str> {
    columns.iter().map(|column| column.name.as_str()).collect()
}

fn is_oracle_rowid(db_type: &str, column: &EditableQueryColumn) -> bool {
    db_type == "oracle"
        && !column.source_name_quoted
        && column.source_name.as_deref().is_some_and(|name| name.to_uppercase() == "ROWID")
}

/// `bindColumnsForSource` (`QS:653-679`).
fn bind_columns_for_source(
    db_type: &str,
    analysis: &EditableQueryInfo,
    source: &EditableQuerySource,
    table_columns: &[dbx_core::db::ColumnInfo],
    all_sources: &[(&EditableQuerySource, &[dbx_core::db::ColumnInfo])],
) -> EditableQueryInfo {
    let table_names = names(table_columns);
    let mut out = analysis.clone();
    for column in out.columns.iter_mut() {
        let Some(source_name) = column.source_name.clone() else { continue };
        if let Some(key) = &column.source_key {
            if key != &source.key || is_oracle_rowid(db_type, column) {
                continue;
            }
            column.source_name =
                resolve_metadata_column_name(db_type, &source_name, Some(column.source_name_quoted), &table_names)
                    .map(str::to_owned);
            continue;
        }
        if column.source_qualifier.is_some() {
            continue;
        }
        let matches: Vec<(&EditableQuerySource, String)> = all_sources
            .iter()
            .filter_map(|(entry, columns)| {
                let names = names(columns);
                resolve_metadata_column_name(db_type, &source_name, Some(column.source_name_quoted), &names)
                    .map(|name| (*entry, name.to_owned()))
            })
            .collect();
        if let [(matched, canonical)] = matches.as_slice() {
            if matched.key == source.key {
                column.source_name = Some(canonical.clone());
                column.source_key = Some(source.key.clone());
            }
        }
    }
    out
}

/// `expandStarProjectionColumnsForSource` (`QS:691-708`).
fn expand_star_projection_columns_for_source(
    analysis: &EditableQueryInfo,
    source: &EditableQuerySource,
    table_columns: &[dbx_core::db::ColumnInfo],
) -> EditableQueryInfo {
    if analysis.select_star || !analysis.columns.iter().any(|column| column.star) {
        return analysis.clone();
    }
    let mut out = analysis.clone();
    out.columns = analysis
        .columns
        .iter()
        .flat_map(|column| {
            if !column.star || column.source_key.as_ref().is_some_and(|key| key != &source.key) {
                return vec![column.clone()];
            }
            table_columns
                .iter()
                .map(|table_column| EditableQueryColumn {
                    source_name: Some(table_column.name.clone()),
                    source_name_quoted: false,
                    source_qualifier: column.source_qualifier.clone(),
                    source_key: Some(source.key.clone()),
                    star: false,
                    result_name: table_column.name.clone(),
                    expression: match &column.source_qualifier {
                        Some(qualifier) => format!("{qualifier}.{}", table_column.name),
                        None => table_column.name.clone(),
                    },
                })
                .collect()
        })
        .collect();
    out
}

/// `allPrimaryKeysPresent` (`lib/sql/sqlAnalysis.ts:818-834`).
fn all_primary_keys_present(
    primary_keys: &[String],
    result_columns: &[String],
    analysis: Option<&EditableQueryInfo>,
    source_key: Option<&str>,
    db_type: &str,
) -> bool {
    if let Some(analysis) = analysis.filter(|analysis| !analysis.select_star) {
        let mut selected: Vec<&str> = Vec::new();
        for column in &analysis.columns {
            let Some(name) = column.source_name.as_deref() else { continue };
            if source_key.is_some() && column.source_key.as_deref() != source_key {
                continue;
            }
            if is_oracle_rowid(db_type, column) && column.source_key.as_deref() == source_key {
                selected.push(DBX_ROWID_COLUMN);
            }
            selected.push(name);
        }
        return primary_keys.iter().all(|key| selected.contains(&key.as_str()));
    }
    primary_keys.iter().all(|key| result_columns.contains(key))
}

/// `primaryKeysPresentForSource` (`QS:681-689`).
fn primary_keys_present_for_source(
    db_type: &str,
    primary_keys: &[String],
    result_columns: &[String],
    analysis: &EditableQueryInfo,
    source_key: &str,
    table_columns: &[dbx_core::db::ColumnInfo],
) -> bool {
    if !analysis.select_star {
        return all_primary_keys_present(primary_keys, result_columns, Some(analysis), Some(source_key), db_type);
    }
    let metadata_names = names(table_columns);
    let canonical: Vec<String> = result_columns
        .iter()
        .filter_map(|column| resolve_metadata_column_name(db_type, column, None, &metadata_names).map(str::to_owned))
        .collect();
    all_primary_keys_present(primary_keys, &canonical, None, None, db_type)
}

/// `matchColumnsForResult` (`lib/sql/sqlAnalysis.ts:836-849`).
fn match_columns_for_result<'a>(
    analysis: &'a EditableQueryInfo,
    result_columns: &[String],
) -> Option<Vec<&'a EditableQueryColumn>> {
    let mut matches = Vec::with_capacity(result_columns.len());
    let mut search_from = 0;
    for result in result_columns {
        let mut found = analysis
            .columns
            .iter()
            .enumerate()
            .skip(search_from)
            .find(|(_, column)| &column.result_name == result)
            .map(|(index, _)| index);
        if found.is_none() {
            let lower = result.to_lowercase();
            let case_only: Vec<usize> = analysis
                .columns
                .iter()
                .enumerate()
                .skip(search_from)
                .filter(|(_, column)| column.result_name.to_lowercase() == lower)
                .map(|(index, _)| index)
                .collect();
            if case_only.len() == 1 {
                found = Some(case_only[0]);
            }
        }
        let index = found?;
        matches.push(&analysis.columns[index]);
        search_from = index + 1;
    }
    Some(matches)
}

/// `allEditableColumnsWriteable` (`lib/sql/sqlAnalysis.ts:851-855`).
fn all_editable_columns_writeable(
    analysis: &EditableQueryInfo,
    result_columns: &[String],
    source_key: Option<&str>,
) -> bool {
    if analysis.select_star {
        return true;
    }
    match_columns_for_result(analysis, result_columns).is_some_and(|matched| {
        matched.iter().all(|column| {
            source_key.is_none() || column.source_name.is_none() || column.source_key.as_deref() == source_key
        })
    })
}

/// `sourceColumnsForResult` (`lib/sql/sqlAnalysis.ts:857-868`).
fn source_columns_for_result(
    analysis: &EditableQueryInfo,
    result_columns: &[String],
    source_key: Option<&str>,
    db_type: &str,
    primary_keys: &[String],
) -> Option<Vec<Option<String>>> {
    if analysis.select_star {
        return None;
    }
    let matched = match_columns_for_result(analysis, result_columns)?;
    Some(
        matched
            .into_iter()
            .map(|column| {
                if source_key.is_some() && column.source_key.as_deref() != source_key {
                    return None;
                }
                if is_oracle_rowid(db_type, column) && column.source_key.as_deref() == source_key {
                    return (primary_keys.len() == 1 && primary_keys[0] == DBX_ROWID_COLUMN)
                        .then(|| DBX_ROWID_COLUMN.to_owned());
                }
                column.source_name.clone()
            })
            .collect(),
    )
}

/// `canUseQueryKeylessRowPredicate` (`QS:4825-4831`).
fn can_use_query_keyless_row_predicate(db: Option<DatabaseType>, meta: &TableMeta) -> bool {
    if !can_use_keyless_row_predicate(db, &meta.primary_keys) {
        return false;
    }
    db_name(db) != "oracle" || !meta.table_type.trim().is_empty()
}

/// `canInsertIntoEditableQuerySource` (`QS:4787-4791`). The local completion-table lookup for an
/// unknown table type (`knownEditableQuerySourceTableType`) is not consulted: unknown reads as a table.
fn can_insert_into_source(
    db: Option<DatabaseType>,
    meta: &TableMeta,
    source_columns: Option<&[Option<String>]>,
) -> bool {
    let Some(source_columns) = source_columns.filter(|columns| !columns.is_empty()) else { return false };
    if !can_insert_rows(db)
        || !source_columns.iter().all(|column| column.as_deref().is_some_and(|name| !name.is_empty()))
    {
        return false;
    }
    !meta.table_type.to_uppercase().contains("VIEW")
}

struct ResultColumnInfo {
    comments: Vec<Option<String>>,
    mapping: Vec<Option<DisplaySourceColumn>>,
}

/// `resolveResultColumnInfo` (`QS:4747-4773`) over `resolveSourceColumnsByOrdinal` (`sqlAnalysis.ts:196`).
fn result_column_info(
    db_type: &str,
    analysis: &EditableQueryInfo,
    result_columns: &[String],
    loaded: &[Loaded],
) -> ResultColumnInfo {
    let expanded = expand_projection_columns_for_sources(analysis, loaded);
    let mut comments = Vec::with_capacity(result_columns.len());
    let mut mapping = Vec::with_capacity(result_columns.len());
    for index in 0..result_columns.len() {
        let resolved = expanded
            .get(index)
            .and_then(|column| column.as_ref())
            .and_then(|column| resolve_projection(db_type, column, loaded));
        let Some((source_key, source_column)) = resolved else {
            comments.push(None);
            mapping.push(None);
            continue;
        };
        let entry = loaded.iter().find(|entry| entry.source.key == source_key);
        let comment = entry
            .and_then(|entry| entry.meta.columns.iter().find(|column| column.name == source_column))
            .and_then(|column| column.comment.as_deref())
            .map(str::trim)
            .filter(|comment| !comment.is_empty())
            .map(str::to_owned);
        comments.push(comment);
        mapping.push(entry.map(|entry| DisplaySourceColumn {
            source_key: source_key.clone(),
            source_column: source_column.clone(),
            database: entry.meta.database.clone(),
            schema: entry.meta.schema.clone(),
            table_name: entry.meta.table_name.clone(),
        }));
    }
    ResultColumnInfo { comments, mapping }
}

/// `expandProjectionColumnsForSources` (`sqlAnalysis.ts:108-147`).
fn expand_projection_columns_for_sources(
    analysis: &EditableQueryInfo,
    loaded: &[Loaded],
) -> Vec<Option<EditableQueryColumn>> {
    let plain = |key: &str, name: &str| EditableQueryColumn {
        source_name: Some(name.to_owned()),
        source_name_quoted: false,
        source_qualifier: None,
        source_key: Some(key.to_owned()),
        star: false,
        result_name: name.to_owned(),
        expression: name.to_owned(),
    };
    if analysis.select_star || analysis.columns.is_empty() {
        return loaded
            .iter()
            .flat_map(|entry| entry.meta.columns.iter().map(|column| Some(plain(&entry.source.key, &column.name))))
            .collect();
    }
    let mut expanded = Vec::new();
    for column in &analysis.columns {
        if !column.star {
            expanded.push(Some(column.clone()));
            continue;
        }
        let Some(entry) = loaded.iter().find(|entry| Some(&entry.source.key) == column.source_key.as_ref()) else {
            expanded.push(None);
            continue;
        };
        for table_column in &entry.meta.columns {
            expanded.push(Some(EditableQueryColumn {
                star: false,
                source_name: Some(table_column.name.clone()),
                source_name_quoted: false,
                result_name: table_column.name.clone(),
                expression: match &column.source_qualifier {
                    Some(qualifier) => format!("{qualifier}.{}", table_column.name),
                    None => table_column.name.clone(),
                },
                ..column.clone()
            }));
        }
    }
    expanded
}

/// `resolveProjectionColumnToSource` (`sqlAnalysis.ts:149-180`).
fn resolve_projection(db_type: &str, column: &EditableQueryColumn, loaded: &[Loaded]) -> Option<(String, String)> {
    let source_name = column.source_name.as_deref().filter(|name| !name.is_empty())?;
    if column.star || (column.source_qualifier.is_some() && column.source_key.is_none()) {
        return None;
    }
    if let Some(key) = &column.source_key {
        let entry = loaded.iter().find(|entry| &entry.source.key == key)?;
        let names = names(&entry.meta.columns);
        return resolve_metadata_column_name(db_type, source_name, Some(column.source_name_quoted), &names)
            .map(|name| (key.clone(), name.to_owned()));
    }
    let matches: Vec<(String, String)> = loaded
        .iter()
        .filter_map(|entry| {
            let names = names(&entry.meta.columns);
            resolve_metadata_column_name(db_type, source_name, Some(column.source_name_quoted), &names)
                .map(|name| (entry.source.key.clone(), name.to_owned()))
        })
        .collect();
    (matches.len() == 1).then(|| matches.into_iter().next()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbx_core::db::ColumnInfo;
    use dbx_core::sql_editability::analyze_editable_query_editability;

    fn column(name: &str, pk: bool) -> ColumnInfo {
        ColumnInfo { name: name.into(), data_type: "int".into(), is_primary_key: pk, ..Default::default() }
    }

    fn meta(table: &str, columns: Vec<ColumnInfo>) -> Arc<TableMeta> {
        let primary_keys = columns.iter().filter(|c| c.is_primary_key).map(|c| c.name.clone()).collect();
        Arc::new(TableMeta {
            catalog: None,
            database: "app".into(),
            schema: None,
            table_name: table.into(),
            table_type: String::new(),
            columns,
            indexes: vec![],
            primary_keys,
        })
    }

    fn mysql() -> Option<DatabaseType> {
        serde_json::from_value(serde_json::json!("mysql")).ok()
    }

    #[test]
    fn joined_result_reads_complex_source() {
        let sql = "select o.id, o.amount, u.name from orders o join users u on o.user_id = u.id";
        let editability = analyze_editable_query_editability(sql);
        let columns: Vec<String> = ["id", "amount", "name"].iter().map(|s| s.to_string()).collect();
        let load = |source: &EditableQuerySource| match source.table_name.as_str() {
            "orders" => {
                Some(meta("orders", vec![column("id", true), column("user_id", false), column("amount", false)]))
            }
            "users" => Some(meta("users", vec![column("id", true), column("name", false)])),
            _ => None,
        };
        let patch = query_meta_patch(&editability, &columns, &load, mysql());
        assert_eq!(patch.editability_reason, Some(QueryEditabilityReason::ComplexSource));
        assert!(!patch.editable());
        assert!(patch.table_meta.is_none());
        let mapping = patch.display_source_columns.expect("mapping");
        assert_eq!(mapping[2].as_ref().map(|m| m.table_name.as_str()), Some("users"));
    }

    #[test]
    fn simple_select_binds_source_columns() {
        let editability = analyze_editable_query_editability("select id, name as full_name from users");
        let columns: Vec<String> = ["id", "full_name"].iter().map(|s| s.to_string()).collect();
        let load = |_: &EditableQuerySource| Some(meta("users", vec![column("id", true), column("name", false)]));
        let patch = query_meta_patch(&editability, &columns, &load, mysql());
        assert!(patch.editable());
        assert_eq!(patch.source_columns, Some(vec![Some("id".into()), Some("name".into())]));
        assert!(patch.header_meta.is_some());
    }
}
