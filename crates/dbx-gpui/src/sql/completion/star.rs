//! `SELECT *` expansion: `buildSelectStarExpansion` (SC:4017), the star item (SC:4034), the
//! `alias.*` items (SC:4047) and QE's expandSelectStar target (QE:1193 `selectStarExpansionTargetForView`).

use std::collections::HashSet;
use std::ops::Range;

use dbx_core::models::connection::DatabaseType;

use super::context::{Context, ReferencedTable};
use super::items::{columns_for_referenced_table, referenced_table_matches_qualifier};
use super::quoting::{normalize_identifier_part, quote_apply_identifier, quote_select_star_column, ApplyDialect};
use super::ranking::{compute_boost, matches_prefix};
use super::{code_mirror_dialect, Column, CompletionItem, ItemKind, OrderedMap, SchemaSnapshot, Translations};
use crate::sql::semantic::{Confidence, CursorKind};

/// `uniqueColumnsByName`.
pub(crate) fn unique_columns_by_name(columns: Vec<Column>) -> Vec<Column> {
    let mut seen = HashSet::new();
    columns.into_iter().filter(|c| seen.insert(normalize_identifier_part(&c.name))).collect()
}

/// A detail preview cut to 60 characters (`x.length > 60 ? x.slice(0, 57) + "..." : x`).
pub(crate) fn preview(text: &str) -> String {
    if text.encode_utf16().count() > 60 {
        let cut: String = text.chars().take(57).collect();
        format!("{cut}...")
    } else {
        text.to_string()
    }
}

fn referenced_for_select_all(context: &Context) -> Vec<&ReferencedTable> {
    match context.qualifier {
        None => context.referenced_tables.iter().collect(),
        Some(_) => {
            context.referenced_tables.iter().filter(|t| referenced_table_matches_qualifier(t, context)).collect()
        }
    }
}

/// `columnsForSelectAllReferencedTable`.
fn columns_for_select_all(table: &ReferencedTable, columns: &OrderedMap<Vec<Column>>) -> Vec<Column> {
    let found = columns_for_referenced_table(table, columns);
    if !found.is_empty() {
        return found;
    }
    table
        .columns
        .iter()
        .flatten()
        .map(|name| Column {
            name: name.clone(),
            table: table.name.clone(),
            schema: table.schema.clone(),
            ..Default::default()
        })
        .collect()
}

fn expansion_columns(context: &Context, columns: &OrderedMap<Vec<Column>>) -> Vec<Column> {
    let references = referenced_for_select_all(context);
    if context.qualifier.is_some() || references.len() > 1 {
        return references
            .into_iter()
            .flat_map(|r| unique_columns_by_name(columns_for_select_all(r, columns)))
            .collect();
    }
    unique_columns_by_name(columns.values().flatten().cloned().collect())
}

fn expansion_list(
    columns: &[Column],
    qualifier: Option<&str>,
    already_typed: bool,
    dialect: Option<ApplyDialect>,
    db: Option<&str>,
) -> String {
    columns
        .iter()
        .enumerate()
        .map(|(index, column)| {
            let name = quote_select_star_column(&column.name, dialect, db);
            match qualifier {
                Some(q) if !(already_typed && index == 0) => format!("{q}.{name}"),
                _ => name,
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `buildSelectStarExpansion(context, columnsByTable, dialect, qualifierSql, databaseType)`.
pub fn build_select_star_expansion(
    context: &Context,
    columns: &OrderedMap<Vec<Column>>,
    dialect: Option<ApplyDialect>,
    qualifier_sql: Option<&str>,
    db: Option<&str>,
) -> Option<String> {
    let cols = expansion_columns(context, columns);
    if cols.is_empty() {
        return None;
    }
    if let Some(q) = qualifier_sql {
        return Some(expansion_list(&cols, Some(q), true, dialect, db));
    }
    let references = referenced_for_select_all(context);
    if references.len() <= 1 {
        return Some(
            cols.iter().map(|c| quote_select_star_column(&c.name, dialect, db)).collect::<Vec<_>>().join(", "),
        );
    }
    Some(
        references
            .into_iter()
            .flat_map(|reference| {
                let qualifier = reference.alias_sql.clone().unwrap_or_else(|| match &reference.alias {
                    Some(alias) => quote_apply_identifier(alias, dialect),
                    None => quote_apply_identifier(&reference.name, dialect),
                });
                unique_columns_by_name(columns_for_select_all(reference, columns))
                    .into_iter()
                    .map(move |c| format!("{qualifier}.{}", quote_select_star_column(&c.name, dialect, db)))
            })
            .collect::<Vec<_>>()
            .join(", "),
    )
}

/// `buildStarExpansionItem`.
pub(crate) fn star_expansion_item(
    context: &Context,
    columns: &OrderedMap<Vec<Column>>,
    t: &Translations,
    dialect: Option<ApplyDialect>,
    db: Option<&str>,
) -> Option<CompletionItem> {
    let expansion = build_select_star_expansion(context, columns, dialect, context.qualifier.as_deref(), db)?;
    let count = expansion_columns(context, columns).len();
    let detail =
        format!("{}: {}", t.star_expansion_columns.replace("{count}", &count.to_string()), preview(&expansion));
    Some(CompletionItem::new("* → columns", ItemKind::Snippet, 1900.0).detail(detail).apply(expansion))
}

/// `selectAllColumnItemMatchesPrefix`.
pub(crate) fn select_all_matches_prefix(
    label: &str,
    reference: &ReferencedTable,
    columns: &[Column],
    prefix: &str,
) -> bool {
    prefix.is_empty()
        || matches_prefix(label, prefix)
        || matches_prefix(&reference.name, prefix)
        || reference.alias.as_ref().is_some_and(|a| !a.is_empty() && matches_prefix(a, prefix))
        || columns.iter().any(|c| matches_prefix(&c.name, prefix))
}

/// `selectAllColumnItemPrefixBoost`.
pub(crate) fn select_all_prefix_boost(
    label: &str,
    reference: &ReferencedTable,
    columns: &[Column],
    prefix: &str,
) -> f64 {
    if prefix.is_empty() {
        return 0.0;
    }
    let mut best = compute_boost(label, prefix).max(compute_boost(&reference.name, prefix));
    if let Some(alias) = reference.alias.as_ref().filter(|a| !a.is_empty()) {
        best = best.max(compute_boost(alias, prefix));
    }
    for c in columns {
        best = best.max(compute_boost(&c.name, prefix));
    }
    best.max(0.0).min(1000.0)
}

/// `buildSelectAllColumnItems`.
pub(crate) fn select_all_column_items(
    context: &Context,
    columns: &OrderedMap<Vec<Column>>,
    t: &Translations,
    dialect: Option<ApplyDialect>,
    db: Option<&str>,
) -> Vec<CompletionItem> {
    if !context.select_list_column_context
        || context.statement_kind != super::SqlStatementKind::Select
        || context.on_star
        || context.referenced_tables.is_empty()
    {
        return Vec::new();
    }
    let should_qualify = context.qualifier.is_some() || context.referenced_tables.len() > 1;
    let mut emitted = HashSet::new();
    let mut items: Vec<CompletionItem> = Vec::new();
    for reference in referenced_for_select_all(context) {
        let display = context
            .qualifier
            .clone()
            .or(reference.alias.clone().filter(|a| !a.is_empty()))
            .unwrap_or_else(|| reference.name.clone());
        let key = format!("{display}.{}.{}", reference.schema.as_deref().unwrap_or(""), reference.name).to_lowercase();
        if !emitted.insert(key) {
            continue;
        }
        let cols = unique_columns_by_name(columns_for_select_all(reference, columns));
        if cols.is_empty() {
            continue;
        }
        let label = format!("{display}.*");
        if !select_all_matches_prefix(&label, reference, &cols, &context.prefix) {
            continue;
        }
        let qualifier = context
            .qualifier
            .clone()
            .or(reference.alias.clone().filter(|a| !a.is_empty()))
            .or_else(|| should_qualify.then(|| quote_apply_identifier(&reference.name, dialect)));
        let expansion = expansion_list(&cols, qualifier.as_deref(), context.qualifier.is_some(), dialect, db);
        let count = t.star_expansion_columns.replace("{count}", &cols.len().to_string());
        let boost = 2400.0 + select_all_prefix_boost(&label, reference, &cols, &context.prefix) - items.len() as f64;
        items.push(
            CompletionItem::new(label, ItemKind::Snippet, boost)
                .detail(format!("{count}: {}", preview(&expansion)))
                .apply(expansion),
        );
    }
    items
}

/// The `expandSelectStar` command (`Mod+Shift+X`): the `*` under the caret and its column list
/// (QE:1193 `selectStarExpansionTargetForView` + QE:2887). `None` when the caret is not on a
/// `SELECT *` whose sources are all known tables with loaded columns.
pub fn select_star_expansion(
    sql: &str,
    cursor: usize,
    schema: &SchemaSnapshot,
    db: Option<DatabaseType>,
) -> Option<(Range<usize>, String)> {
    let db = db.map(super::database_type_name);
    select_star_expansion_for(sql, cursor, schema, db).map(|(range, text, _)| (range, text))
}

/// [`select_star_expansion`] with the column keys it read (fixture replay).
pub fn select_star_expansion_for(
    sql: &str,
    cursor: usize,
    schema: &SchemaSnapshot,
    db: Option<&str>,
) -> Option<(Range<usize>, String, Vec<String>)> {
    let behavior = super::behavior_dialect(db);
    let model = crate::sql::semantic::build_model(sql, cursor, db, Some(behavior));
    let intent = &model.cursor_intent;
    let range = intent.replacement_range;
    if intent.kind != CursorKind::Star
        || intent.confidence != Confidence::High
        || sql.get(range.start..range.end) != Some("*")
    {
        return None;
    }
    let sources = model.select_star_table_sources();
    if sources.is_empty() {
        return None;
    }
    let references: Vec<ReferencedTable> = sources
        .iter()
        .map(|source| {
            let parts = source.qualified_name.as_ref().map(|n| n.parts.as_slice()).unwrap_or(&[]);
            ReferencedTable {
                name: source
                    .metadata_target
                    .as_ref()
                    .and_then(|t| t.table.clone())
                    .unwrap_or_else(|| source.name.clone()),
                name_quoted: Some(parts.last().is_some_and(|p| p.quote.is_some())),
                database: source.metadata_target.as_ref().and_then(|t| t.database.clone()),
                schema: source
                    .metadata_target
                    .as_ref()
                    .and_then(|t| t.schema.clone())
                    .or_else(|| source.qualifier_parts.last().cloned()),
                schema_quoted: (!source.qualifier_parts.is_empty())
                    .then(|| parts.len().checked_sub(2).is_some_and(|i| parts[i].quote.is_some())),
                alias: source.alias.clone(),
                alias_sql: match source.alias_span {
                    Some(span) => Some(sql[span.start..span.end].to_string()),
                    None => source.alias.clone(),
                },
                columns: None,
                column_aliases: None,
            }
        })
        .collect();
    let legacy = super::context::get_context(sql, cursor, db, Some(behavior));
    let context = super::context::context_from_semantic(&model, legacy);
    if context.statement_kind != super::SqlStatementKind::Select || !context.on_star {
        return None;
    }
    let mut by_reference: OrderedMap<Vec<Column>> = OrderedMap::new();
    for reference in &references {
        let ref_schema = reference.schema.clone().or_else(|| schema.current_schema.clone());
        let key = match &ref_schema {
            Some(s) => format!("{s}.{}", reference.name),
            None => reference.name.clone(),
        };
        let columns = schema
            .columns_by_table
            .get(&key)
            .or_else(|| schema.columns_by_table.get(&reference.name))
            .cloned()
            .unwrap_or_default();
        if !columns.is_empty() {
            by_reference.insert(key, columns);
        }
    }
    if by_reference.len() != references.len() {
        return None;
    }
    let qualifier_sql = model.select_star_qualifier_sql();
    let context = Context { referenced_tables: references, ..context };
    // QE:2887 passes `props.dialect` (the CodeMirror dialect) as the apply dialect.
    let dialect = ApplyDialect::parse(code_mirror_dialect(db));
    let expansion = build_select_star_expansion(&context, &by_reference, dialect, qualifier_sql.as_deref(), db)?;
    Some((range.start..range.end, expansion, by_reference.keys().cloned().collect()))
}
