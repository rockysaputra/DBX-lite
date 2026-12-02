//! Shared row-source references: a port of `lib/sql/semantic/references.ts`, used by the
//! diagnostics (`mergeSqlSemanticReferenceAnalysis`), the intention actions and hover
//! (`resolveSqlSemanticNavigationTarget`).
//!
//! Text spans are dbx-core's [`SqlTextSpan`] (1-based lines and columns). Columns count characters,
//! as sqlparser's do (Vue counts UTF-16 units; they agree outside the astral planes).

use dbx_core::sql_analysis::{SqlColumnReference, SqlReferenceAnalysis, SqlReferenceScope, SqlTextSpan};

use super::model::{Confidence, CursorKind, Model, RowSource, RowSourceKind};
use crate::sql::tokens::Span;

/// `SqlTableReference & { database?, columns?, semanticSourceId?, semanticSourceKind? }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableReference {
    pub name: String,
    pub database: Option<String>,
    pub schema: Option<String>,
    pub alias: Option<String>,
    pub span: SqlTextSpan,
    pub scope_id: Option<usize>,
    pub columns: Option<Vec<String>>,
    pub semantic_source_id: Option<String>,
    pub semantic_source_kind: Option<RowSourceKind>,
}

/// `SqlReferenceAnalysis` with [`TableReference`] tables.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReferenceAnalysis {
    pub tables: Vec<TableReference>,
    pub columns: Vec<SqlColumnReference>,
    pub scopes: Vec<SqlReferenceScope>,
}

impl From<SqlReferenceAnalysis> for ReferenceAnalysis {
    fn from(analysis: SqlReferenceAnalysis) -> Self {
        ReferenceAnalysis {
            tables: analysis
                .tables
                .into_iter()
                .map(|table| TableReference {
                    name: table.name,
                    database: None,
                    schema: table.schema,
                    alias: table.alias,
                    span: table.span,
                    scope_id: Some(table.scope_id),
                    columns: None,
                    semantic_source_id: None,
                    semantic_source_kind: None,
                })
                .collect(),
            columns: analysis.columns,
            scopes: analysis.scopes,
        }
    }
}

/// `SqlSemanticNavigationTarget`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationTarget {
    pub name: String,
    pub database: Option<String>,
    pub schema: Option<String>,
    pub alias: Option<String>,
    pub columns: Option<Vec<String>>,
    pub source: RowSource,
}

/// `offsetToLineColumn` (references.ts:20): 1-based line, 0-based column in characters.
pub fn offset_to_line_column(sql: &str, offset: usize) -> (usize, usize) {
    let mut safe = offset.min(sql.len());
    while !sql.is_char_boundary(safe) {
        safe -= 1;
    }
    let before = &sql[..safe];
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |at| at + 1);
    (line, before[line_start..].chars().count())
}

/// The byte offset of 1-based `line`, 0-based character `column` (clamped to the line's end), or
/// `None` past the last line (`sqlTextPositionToOffset` / `lineColumnToOffset`).
pub fn line_column_to_offset(sql: &str, line: usize, column: usize) -> Option<usize> {
    if line < 1 {
        return None;
    }
    let mut start = 0;
    for _ in 1..line {
        start = sql[start..].find('\n').map(|at| start + at + 1)?;
    }
    let end = sql[start..].find('\n').map_or(sql.len(), |at| start + at);
    let text = &sql[start..end];
    Some(start + text.char_indices().nth(column).map_or(text.len(), |(at, _)| at))
}

/// `semanticSpanToSqlTextSpan` (references.ts:33).
pub fn semantic_span_to_text_span(sql: &str, span: Span) -> SqlTextSpan {
    let (start_line, start_column) = offset_to_line_column(sql, span.start);
    let (end_line, end_column) = offset_to_line_column(sql, span.end.max(span.start));
    SqlTextSpan { start_line, start_column: start_column + 1, end_line, end_column: end_column.max(start_column + 1) }
}

/// `normalized` (references.ts:44): quotes trimmed, lower case.
pub fn normalized(value: Option<&str>) -> String {
    let value = value.unwrap_or("");
    let value = value.trim_start_matches(['`', '"', '[']);
    value.trim_end_matches(['`', '"', ']']).to_lowercase()
}

fn source_schema(source: &RowSource) -> Option<String> {
    source
        .metadata_target
        .as_ref()
        .and_then(|target| target.schema.clone())
        .or_else(|| source.qualifier_parts.last().cloned())
}

fn source_database(source: &RowSource) -> Option<String> {
    source.metadata_target.as_ref().and_then(|target| target.database.clone())
}

fn source_table_name(source: &RowSource) -> String {
    source.metadata_target.as_ref().and_then(|target| target.table.clone()).unwrap_or_else(|| source.name.clone())
}

fn source_reference_key(table: &TableReference) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}",
        normalized(table.database.as_deref()),
        normalized(table.schema.as_deref()),
        normalized(Some(&table.name)),
        normalized(table.alias.as_deref()),
        table.span.start_line,
        table.span.start_column
    )
}

fn model_is_usable(model: &Model) -> bool {
    model.cursor_intent.kind != CursorKind::Suppressed && model.cursor_intent.confidence != Confidence::Low
}

/// `sqlSemanticTableReferences(model, scopeId)`.
pub fn table_references(model: &Model, scope_id: Option<usize>) -> Vec<TableReference> {
    if !model_is_usable(model) {
        return Vec::new();
    }
    model
        .row_sources
        .iter()
        .filter(|source| source.kind != RowSourceKind::Unknown)
        .map(|source| {
            let span = source
                .qualified_name
                .as_ref()
                .map(|name| name.span)
                .or(source.alias_span)
                .unwrap_or(source.source_span);
            TableReference {
                name: source_table_name(source),
                database: source_database(source),
                schema: source_schema(source),
                alias: source.alias.clone(),
                span: semantic_span_to_text_span(model.sql, span),
                scope_id,
                columns: source.columns.clone().filter(|columns| !columns.is_empty()),
                semantic_source_id: Some(source.id.clone()),
                semantic_source_kind: Some(source.kind),
            }
        })
        .collect()
}

/// `mergeSqlSemanticReferenceAnalysis(analysis, model)`: the model's sources fill what the parser
/// left out; a parser table the model also found keeps its own fields.
pub fn merge_reference_analysis(analysis: ReferenceAnalysis, model: &Model) -> ReferenceAnalysis {
    let scope_id = analysis
        .tables
        .first()
        .and_then(|table| table.scope_id)
        .or(analysis.columns.first().map(|column| column.scope_id))
        .or(Some(0));
    let semantic_tables = table_references(model, scope_id);
    if semantic_tables.is_empty() {
        return analysis;
    }
    // The JS `Map` keyed by `sourceReferenceKey`, in insertion order.
    let mut merged: Vec<(String, TableReference)> = Vec::new();
    let set = |merged: &mut Vec<(String, TableReference)>, key: String, table: TableReference| match merged
        .iter_mut()
        .find(|(existing, _)| *existing == key)
    {
        Some(entry) => entry.1 = table,
        None => merged.push((key, table)),
    };
    for table in analysis.tables {
        set(&mut merged, source_reference_key(&table), table);
    }
    for table in semantic_tables {
        let existing = merged.iter_mut().map(|(_, candidate)| candidate).find(|candidate| {
            let differs = |left: &Option<String>, right: &Option<String>| match (left, right) {
                (Some(left), Some(right)) => normalized(Some(left)) != normalized(Some(right)),
                _ => false,
            };
            normalized(Some(&candidate.name)) == normalized(Some(&table.name))
                && !differs(&candidate.database, &table.database)
                && !differs(&candidate.alias, &table.alias)
                && !differs(&candidate.schema, &table.schema)
        });
        match existing {
            Some(existing) => {
                existing.database = existing.database.take().or(table.database);
                existing.schema = existing.schema.take().or(table.schema);
                existing.alias = existing.alias.take().or(table.alias);
                existing.columns = existing.columns.take().or(table.columns);
                existing.semantic_source_id = existing.semantic_source_id.take().or(table.semantic_source_id);
            }
            None => {
                let key = source_reference_key(&table);
                set(&mut merged, key, table);
            }
        }
    }
    ReferenceAnalysis { tables: merged.into_iter().map(|(_, table)| table).collect(), ..analysis }
}

/// `resolveSqlSemanticNavigationTarget(model, identifierParts)`: the row source an identifier
/// (`[db.]schema.table`, `alias` or `table`) names.
pub fn resolve_navigation_target(model: &Model, identifier_parts: &[String]) -> Option<NavigationTarget> {
    if !model_is_usable(model) || identifier_parts.is_empty() {
        return None;
    }
    let parts: Vec<String> =
        identifier_parts.iter().map(|part| normalized(Some(part))).filter(|part| !part.is_empty()).collect();
    let name = parts.last().cloned().unwrap_or_default();
    let qualifier = (parts.len() > 1).then(|| parts[parts.len() - 2].clone());
    let database = (parts.len() > 2).then(|| parts[parts.len() - 3].clone());
    let source = model.row_sources.iter().find(|candidate| {
        let candidate_name = normalized(Some(&source_table_name(candidate)));
        let candidate_alias = normalized(candidate.alias.as_deref());
        let candidate_database = normalized(source_database(candidate).as_deref());
        let candidate_schema = normalized(source_schema(candidate).as_deref());
        match &qualifier {
            Some(qualifier) => {
                if database.is_none() && !candidate_alias.is_empty() && candidate_alias == *qualifier {
                    return true;
                }
                candidate_name == name
                    && (candidate_schema.is_empty() || candidate_schema == *qualifier)
                    && database
                        .as_ref()
                        .is_none_or(|database| candidate_database.is_empty() || candidate_database == *database)
            }
            None => candidate_name == name || candidate_alias == name,
        }
    })?;
    Some(NavigationTarget {
        name: source_table_name(source),
        database: source_database(source),
        schema: source_schema(source),
        alias: source.alias.clone(),
        columns: source.columns.clone(),
        source: source.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql::semantic::build_model;

    #[test]
    fn line_columns_round_trip() {
        let sql = "SELECT 1;\nSELECT é FROM t";
        assert_eq!(offset_to_line_column(sql, 0), (1, 0));
        let e = sql.find('é').unwrap();
        assert_eq!(offset_to_line_column(sql, e), (2, 7));
        assert_eq!(line_column_to_offset(sql, 2, 7), Some(e));
        // Past the line's end clamps; past the last line is none.
        assert_eq!(line_column_to_offset(sql, 1, 99), Some(9));
        assert_eq!(line_column_to_offset(sql, 3, 0), None);
    }

    #[test]
    fn navigation_target_by_alias_and_by_name() {
        let sql = "SELECT o.id FROM sales.orders o JOIN customers c ON c.id = o.customer_id";
        // Vue gives no target when the caret's intent is low-confidence (`SELECT o|.id` is a
        // keyword position), so the caret sits at the end, in the ON clause.
        let model = build_model(sql, sql.len(), Some("postgres"), Some("postgres"));
        let by_alias = resolve_navigation_target(&model, &["o".into(), "id".into()]).expect("alias");
        assert_eq!((by_alias.name.as_str(), by_alias.schema.as_deref()), ("orders", Some("sales")));
        let by_name = resolve_navigation_target(&model, &["customers".into()]).expect("name");
        assert_eq!(by_name.alias.as_deref(), Some("c"));
        assert!(resolve_navigation_target(&model, &["nothing".into()]).is_none());
    }

    #[test]
    fn merge_fills_parser_tables_from_the_model() {
        let sql = "WITH r(id) AS (SELECT 1) SELECT * FROM orders o, r";
        let analysis: ReferenceAnalysis =
            dbx_core::sql_analysis::analyze_sql_references(sql, Some("postgres")).expect("parses").into();
        let model = build_model(sql, sql.len(), Some("postgres"), Some("postgres"));
        let merged = merge_reference_analysis(analysis, &model);
        let orders = merged.tables.iter().find(|t| t.name == "orders").expect("orders");
        assert_eq!(orders.alias.as_deref(), Some("o"));
        assert!(orders.semantic_source_id.is_some());
    }
}
