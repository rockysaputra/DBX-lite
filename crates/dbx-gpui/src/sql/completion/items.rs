//! The item builders: `SqlCompletionProvider.build` (SC:1519-1677) and the builders it calls.

use std::collections::{HashMap, HashSet};

use super::context::{Context, ReferencedTable, SqlStatementKind, JOIN_MODIFIERS};
use super::data::data;
use super::functions::{
    active_function_description, active_function_signatures, function_descriptions, search_clickhouse_functions,
};
use super::keywords::{
    active_sql_keywords, function_case, is_oracle_like, keyword_case, keyword_joiner, template_keyword_case,
};
use super::quoting::{
    apply_dialect, normalize_identifier_part, quote_apply_identifier, quote_apply_name, quote_routine_identifier,
    quote_routine_name, ApplyDialect,
};
use super::ranking::{
    compute_boost, dedupe_and_sort, identifier_match_score, matches_identifier_search, matches_prefix, sort_items,
    CompletionHistory,
};
use super::star;
use super::{
    BatchSelectionMode, Column, CompletionItem, ForeignKey, InsertAllColumns, ItemKind, KeywordCase, OrderedMap,
    ProviderInput, Routine, Snippet, Table, Translations,
};
use crate::sql::snippets::{builtin_placeholders, default_snippets, manticore_snippets, resolve_snippet_body};

const MAX_TABLE_COMPLETION_ITEMS: usize = 200;
const EXACT_LABEL_MATCH_BOOST: f64 = 10000.0;
const EXACT_CUSTOM_SNIPPET_TRIGGER_BOOST: f64 = 40000.0;
pub(crate) const ORACLE_SYSTEM_VALUE_NAMES: &[&str] = &[
    "SYSDATE",
    "SYSTIMESTAMP",
    "CURRENT_DATE",
    "CURRENT_TIMESTAMP",
    "LOCALTIMESTAMP",
    "SESSIONTIMEZONE",
    "DBTIMEZONE",
    "USER",
    "UID",
];

/// A column with the `columnsByTable` key it was found under (`SqlCompletionColumn & { key }`).
#[derive(Debug, Clone)]
pub(crate) struct KeyedColumn {
    pub column: Column,
    pub key: String,
}

struct Builder<'a> {
    context: &'a Context,
    input: &'a ProviderInput<'a>,
    dialect: Option<ApplyDialect>,
    db: Option<&'a str>,
    history: &'a CompletionHistory,
    items: Vec<CompletionItem>,
    /// SC's `input.tables` / `input.schemas` when QE looked them up for this position
    /// ([`super::namespace`]); `None` reads the snapshot.
    tables: Option<&'a [Table]>,
    schemas: Option<&'a [String]>,
}

/// `buildSqlCompletionItemsFromContext(context, input)`.
pub fn build_items(context: &Context, input: &ProviderInput, history: &CompletionHistory) -> Vec<CompletionItem> {
    build_items_scoped(context, input, history, None, None)
}

/// [`build_items`] with the table and schema lists QE resolved for the position.
pub fn build_items_scoped(
    context: &Context,
    input: &ProviderInput,
    history: &CompletionHistory,
    tables: Option<&[Table]>,
    schemas: Option<&[String]>,
) -> Vec<CompletionItem> {
    let mut builder = Builder {
        context,
        input,
        dialect: apply_dialect(input.database_type, input.dialect),
        db: input.database_type,
        history,
        items: Vec::new(),
        tables,
        schemas,
    };
    builder.build()
}

impl Builder<'_> {
    fn sorted(&self, mut items: Vec<CompletionItem>) -> Vec<CompletionItem> {
        sort_items(&mut items, self.history);
        items
    }

    fn build(&mut self) -> Vec<CompletionItem> {
        let context = self.context;
        let input = self.input;
        let pending_join = is_pending_join_keyword(context);
        let columns_by_table = &input.schema.columns_by_table;
        if self.db == Some("mongodb") {
            return Vec::new();
        }
        // `this.input.snippets ?? DEFAULT_SQL_SNIPPETS`, plus Manticore Search's own (SC:1554).
        let mut snippets: Vec<Snippet> = input.snippets.map(<[Snippet]>::to_vec).unwrap_or_else(default_snippets);
        if self.db == Some("manticoresearch") {
            snippets.extend(manticore_snippets());
        }
        let custom: Vec<Snippet> = snippets.iter().filter(|s| !is_builtin(s)).cloned().collect();
        let custom_items = snippet_items(&context.prefix, &custom, input.keyword_case, self.db);
        if let Some(values) = context.preferred_value_keywords.as_ref().filter(|v| !v.is_empty()) {
            let mut items = custom_items;
            items.extend(preferred_keyword_items(&context.prefix, values, input.keyword_case));
            return dedupe_and_sort(items, self.history);
        }
        let prefer_referenced = has_matching_referenced_column_prefix(context, columns_by_table);
        self.items.extend(custom_items);
        if !pending_join
            && !context.exclusive_table_suggestions
            && !context.exclusive_column_suggestions
            && !context.exclusive_routine_suggestions
        {
            if !prefer_referenced {
                let builtin: Vec<Snippet> = snippets.iter().filter(|s| is_builtin(s)).cloned().collect();
                self.items.extend(snippet_items(&context.prefix, &builtin, input.keyword_case, self.db));
            }
            if !prefer_referenced || context.suggest_routines {
                let functions = if context.data_type_context { Vec::new() } else { self.function_items() };
                let prefix_lower = context.prefix.to_lowercase();
                self.items.extend(
                    functions
                        .into_iter()
                        .filter(|item| !prefer_referenced || item.label.to_lowercase().starts_with(&prefix_lower)),
                );
                if is_oracle_like(self.db) {
                    for name in ORACLE_SYSTEM_VALUE_NAMES.iter().filter(|name| matches_prefix(name, &context.prefix)) {
                        let label = keyword_case(name, input.keyword_case);
                        self.items.push(
                            CompletionItem::new(
                                label.clone(),
                                ItemKind::Function,
                                compute_boost(name, &context.prefix) + 300.0,
                            )
                            .detail("Oracle system value")
                            .apply(label),
                        );
                    }
                }
            }
        }
        if self.db == Some("manticoresearch") && context.exclusive_routine_suggestions {
            let call_pq: Vec<Snippet> =
                manticore_snippets().into_iter().filter(|s| s.id == "builtin-manticore-call-pq").collect();
            self.items.extend(snippet_items(&context.prefix, &call_pq, input.keyword_case, self.db));
        }
        if !context.preferred_keywords.is_empty() {
            self.items.extend(preferred_keyword_items(
                &context.prefix,
                &context.preferred_keywords,
                input.keyword_case,
            ));
        }
        if !pending_join
            && context.suggest_columns
            && context.qualifier.is_none()
            && context.insert_table.is_none()
            && !context.prefix.is_empty()
        {
            self.items.extend(referenced_alias_items(context, input.translations));
        }
        let not_exclusive = !context.exclusive_table_suggestions
            && !context.exclusive_column_suggestions
            && !context.exclusive_routine_suggestions;
        if not_exclusive && context.prioritize_select_aliases {
            let alias_items = select_alias_items(context);
            self.items.extend(alias_items.iter().cloned());
            if context.is_empty_group_by && context.prefix.is_empty() {
                if let Some(all) = group_by_all_select_alias_item(context, &alias_items, columns_by_table, self.dialect)
                {
                    self.items.push(all);
                }
            }
        }
        if not_exclusive && context.is_group_by && !context.non_aggregated_select_columns.is_empty() {
            self.items.extend(non_aggregated_column_items(context, columns_by_table, self.dialect));
        }
        if not_exclusive && context.suggest_join_conditions {
            self.items.extend(join_condition_items(
                context,
                columns_by_table,
                &input.schema.foreign_keys_by_table,
                self.dialect,
                input.keyword_case,
            ));
        }
        if context.suggest_keywords && !context.exclusive_routine_suggestions && !pending_join {
            self.items.extend(join_modifier_keyword_items(&context.prefix, input.keyword_case));
            self.items.extend(keyword_items(&context.prefix, context, self.db, input.keyword_case));
        } else if !context.prefix.is_empty()
            && !pending_join
            && context.qualifier.is_none()
            && !context.exclusive_table_suggestions
            && !context.exclusive_column_suggestions
        {
            let prefix_lower = context.prefix.to_lowercase();
            self.items.extend(keyword_items(&context.prefix, context, self.db, input.keyword_case).into_iter().filter(
                |item| {
                    let label = item.label.to_lowercase();
                    label.len() > prefix_lower.len() && label.starts_with(&prefix_lower)
                },
            ));
        }
        if !context.exclusive_table_suggestions && context.suggest_columns {
            self.items.extend(column_items(context, columns_by_table, self.dialect));
            self.items.extend(star::select_all_column_items(
                context,
                columns_by_table,
                input.translations,
                self.dialect,
                self.db,
            ));
            self.items.extend(insert_all_column_items(
                context,
                columns_by_table,
                input.translations,
                self.dialect,
                input.keyword_case,
            ));
        }
        let empty_table_name =
            context.prefix.is_empty() && (context.suggest_tables || context.exclusive_table_suggestions);
        if !pending_join
            && !empty_table_name
            && !context.table_alias_after_cursor
            && !context.referenced_tables.is_empty()
            && !context.suggest_columns
            && context.insert_table.is_none()
        {
            self.items.extend(alias_items(context, self.db, input.keyword_case));
        }
        if !context.exclusive_column_suggestions && context.suggest_tables {
            let auto_alias = input.auto_alias_tables && context.auto_alias_table_completions;
            let tables = self.tables.unwrap_or(&input.schema.tables);
            let fk = self.foreign_key_table_items(tables, auto_alias);
            self.items.extend(fk);
            let table_items = self.table_items(tables, auto_alias);
            self.items.extend(table_items);
            if self.db == Some("clickhouse") {
                self.items.extend(clickhouse_items(&context.prefix, context.opening_paren_after_cursor, Some("table")));
            }
            if is_oracle_like(self.db) {
                self.items.extend(oracle_table_function_items(
                    &context.prefix,
                    input.keyword_case,
                    input.function_case,
                ));
            }
            let schemas = self.schemas.unwrap_or(&input.schema.schemas);
            if !schemas.is_empty() {
                self.items.extend(schema_items(&context.prefix, schemas, self.dialect));
            }
        }
        if context.suggest_routines || context.exclusive_routine_suggestions || context.oracle_table_function_context {
            let objects = self.object_items(&input.schema.routines);
            self.items.extend(objects);
        }
        if context.comparison_left_column.is_some() && context.suggest_keywords {
            self.items.extend(comparison_value_items(
                context,
                columns_by_table,
                input.translations,
                input.keyword_case,
            ));
        }
        if context.on_star {
            if let Some(item) =
                star::star_expansion_item(context, columns_by_table, input.translations, self.dialect, self.db)
            {
                self.items.push(item);
            }
        }
        if !context.prefix.is_empty() {
            let prefix_lower = context.prefix.to_lowercase();
            for item in &mut self.items {
                let alias_snippet = item.kind == ItemKind::Snippet
                    && item.apply.as_deref()
                        == Some(alias_completion_apply(&item.label, self.db, input.keyword_case).as_str());
                let exact_label = !alias_snippet && item.label.to_lowercase() == prefix_lower;
                let exact_filter = item.filter_text.as_ref().is_some_and(|f| f.to_lowercase() == prefix_lower);
                if exact_label || exact_filter {
                    item.exact_match = Some(true);
                    item.boost += EXACT_LABEL_MATCH_BOOST;
                }
            }
        }
        dedupe_and_sort(std::mem::take(&mut self.items), self.history)
    }

    fn function_items(&self) -> Vec<CompletionItem> {
        let context = self.context;
        let input = self.input;
        if self.db == Some("clickhouse") {
            return clickhouse_items(&context.prefix, context.opening_paren_after_cursor, None);
        }
        let descriptions = function_descriptions(&input.translations.function_descriptions);
        let d = data();
        let mut items = Vec::new();
        for (name, parameters) in active_function_signatures(self.db).iter() {
            if !matches_prefix(name, &context.prefix) {
                continue;
            }
            let label = function_case(name, input.function_case);
            let params = parameters
                .iter()
                .map(|p| format!("${{{}}}", template_keyword_case(p, input.keyword_case)))
                .collect::<Vec<_>>()
                .join(", ");
            let mysql_apply = if self.db == Some("mysql") { d.mysql_function_apply_templates.get(name) } else { None };
            let apply = match mysql_apply {
                Some(template) => {
                    format!("{label}{}", template_keyword_case(&template[name.len()..], input.keyword_case))
                }
                None => format!("{label}({params})"),
            };
            let detail = active_function_description(self.db, name)
                .map(str::to_string)
                .or_else(|| descriptions.get(name.as_str()).cloned())
                .unwrap_or_else(|| "function".to_string());
            items.push(
                CompletionItem::new(label, ItemKind::Function, compute_boost(name, &context.prefix) + 300.0)
                    .detail(detail)
                    .apply(apply),
            );
        }
        for name in &d.window_functions {
            if !matches_prefix(name, &context.prefix) {
                continue;
            }
            let label = function_case(name, input.function_case);
            let apply = template_keyword_case(
                &format!("{label}() OVER (PARTITION BY ${{col}} ORDER BY ${{col}})"),
                input.keyword_case,
            );
            items.push(
                CompletionItem::new(label, ItemKind::Function, compute_boost(name, &context.prefix) + 250.0)
                    .detail("window function")
                    .apply(apply),
            );
        }
        items
    }

    fn table_items(&self, tables: &[Table], auto_alias: bool) -> Vec<CompletionItem> {
        let context = self.context;
        let prefix = &context.prefix;
        let qualifier_schema = context
            .qualifier
            .as_ref()
            .and_then(|q| q.split('.').filter(|p| !p.is_empty()).next_back().map(str::to_string));
        let existing = existing_aliases(&context.referenced_tables);
        let matching: Vec<&Table> = tables.iter().filter(|t| matches_prefix(&t.name, prefix)).collect();
        let schemas_by_name = collect_schemas_by_table_name(&matching);
        let items: Vec<CompletionItem> = matching
            .iter()
            .map(|table| {
                let qualified_by_context = qualifier_schema
                    .as_ref()
                    .zip(table.schema.as_ref())
                    .is_some_and(|(q, s)| normalize_identifier_part(q) == normalize_identifier_part(s));
                let (ambiguous, default_apply) = self.resolve_qualification(table, &schemas_by_name);
                let raw_supplied =
                    table.apply_name.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                let supplied = match (&raw_supplied, self.dialect) {
                    (Some(raw), Some(ApplyDialect::Sqlserver)) => Some(quote_apply_name(raw, self.dialect)),
                    _ => raw_supplied.clone(),
                };
                let supplied_qualified = supplied.as_deref().is_some_and(|s| s.contains('.'));
                let apply_name = if qualified_by_context {
                    quote_apply_identifier(&table.name, self.dialect)
                } else if ambiguous && table.schema.is_some() && (supplied.is_none() || !supplied_qualified) {
                    default_apply.clone()
                } else {
                    supplied.clone().unwrap_or_else(|| default_apply.clone())
                };
                let alias =
                    if auto_alias { generate_table_completion_alias(&table.name, &existing) } else { String::new() };
                let schema_detail =
                    if ambiguous { table.schema.as_ref().map(|s| format!("{s}.{}", table.name)) } else { None };
                let detail = match (&table.detail, &schema_detail) {
                    (Some(d), Some(s)) => Some(format!("{s}  {d}")),
                    _ => table.detail.clone().or(schema_detail).or_else(|| match table.kind.as_deref() {
                        Some("table") => None,
                        other => other.map(str::to_string),
                    }),
                };
                let mut item = CompletionItem::new(
                    table.name.clone(),
                    ItemKind::Table,
                    compute_boost(&table.name, prefix) + 1000.0 + table.boost.unwrap_or(0.0),
                )
                .detail_opt(detail)
                .apply(format_table_alias_apply(&apply_name, &alias, self.db, self.input.keyword_case));
                let has_supplied = table.apply_name.as_deref().is_some_and(|s| !s.is_empty());
                if has_supplied || ambiguous || (self.db == Some("oracle") && table.schema.is_some()) {
                    item.dedupe_key = Some(apply_name);
                }
                item
            })
            .collect();
        let mut items = self.sorted(items);
        items.truncate(MAX_TABLE_COMPLETION_ITEMS);
        items
    }

    /// `resolveTableSchemaQualification` → `(ambiguousTableName, defaultApplyName)`.
    fn resolve_qualification(
        &self,
        table: &Table,
        schemas_by_name: &HashMap<String, HashSet<String>>,
    ) -> (bool, String) {
        let current = self.input.schema.current_schema.as_deref();
        let oracle_qualification = self.db == Some("oracle")
            && table.schema.as_ref().is_some_and(|s| {
                s.to_uppercase() != "PUBLIC"
                    && current.is_none_or(|c| normalize_identifier_part(s) != normalize_identifier_part(c))
            });
        let ambiguous = self.db != Some("oracle")
            && schemas_by_name.get(&normalize_identifier_part(&table.name)).map_or(0, HashSet::len) > 1;
        let qualified = table.schema.is_some() && (oracle_qualification || ambiguous);
        let default_apply = match (&table.schema, qualified) {
            (Some(schema), true) => format!(
                "{}.{}",
                quote_apply_identifier(schema, self.dialect),
                quote_apply_identifier(&table.name, self.dialect)
            ),
            _ => quote_apply_identifier(&table.name, self.dialect),
        };
        (ambiguous, default_apply)
    }

    fn foreign_key_table_items(&self, tables: &[Table], auto_alias: bool) -> Vec<CompletionItem> {
        let context = self.context;
        let foreign_keys = &self.input.schema.foreign_keys_by_table;
        if foreign_keys.is_empty() || context.referenced_tables.is_empty() {
            return Vec::new();
        }
        let mut candidates: OrderedMap<(&Table, String)> = OrderedMap::new();
        let existing = existing_aliases(&context.referenced_tables);
        for reference in &context.referenced_tables {
            for (owner_key, keys) in foreign_keys.iter() {
                let (owner_name, owner_schema) = foreign_key_owner(owner_key);
                for fk in keys {
                    if referenced_table_matches_name(reference, &owner_name, owner_schema.as_deref()) {
                        if let Some(target) = find_completion_table(tables, &fk.ref_table, fk.ref_schema.as_deref())
                            .filter(|t| matches_prefix(&t.name, &context.prefix))
                        {
                            let detail = format!(
                                "related by {} → {}.{}",
                                fk.column,
                                qualified_name(&fk.ref_table, fk.ref_schema.as_deref()),
                                fk.ref_column
                            );
                            candidates.insert(
                                format!("{}.{}", target.schema.as_deref().unwrap_or(""), target.name).to_lowercase(),
                                (target, detail),
                            );
                        }
                    } else if referenced_table_matches_name(reference, &fk.ref_table, fk.ref_schema.as_deref()) {
                        if let Some(target) = find_completion_table(tables, &owner_name, owner_schema.as_deref())
                            .filter(|t| matches_prefix(&t.name, &context.prefix))
                        {
                            let detail = format!(
                                "related by {}.{} → {}",
                                qualified_name(&owner_name, owner_schema.as_deref()),
                                fk.column,
                                fk.ref_column
                            );
                            candidates.insert(
                                format!("{}.{}", target.schema.as_deref().unwrap_or(""), target.name).to_lowercase(),
                                (target, detail),
                            );
                        }
                    }
                }
            }
        }
        let matching: Vec<&Table> = tables.iter().filter(|t| matches_prefix(&t.name, &context.prefix)).collect();
        let schemas_by_name = collect_schemas_by_table_name(&matching);
        let items = candidates
            .values()
            .map(|(table, detail)| {
                let (ambiguous, apply_name) = self.resolve_qualification(table, &schemas_by_name);
                let alias =
                    if auto_alias { generate_table_completion_alias(&table.name, &existing) } else { String::new() };
                let mut item = CompletionItem::new(
                    table.name.clone(),
                    ItemKind::Table,
                    compute_boost(&table.name, &context.prefix) + 3600.0,
                )
                .detail(detail.clone())
                .apply(format_table_alias_apply(&apply_name, &alias, self.db, self.input.keyword_case));
                if ambiguous || (self.db == Some("oracle") && table.schema.is_some()) {
                    item.dedupe_key = Some(apply_name);
                }
                item
            })
            .collect();
        self.sorted(items)
    }

    fn object_items(&self, objects: &[Routine]) -> Vec<CompletionItem> {
        let context = self.context;
        if completion_qualifier_is_referenced_table(context) {
            return Vec::new();
        }
        let current = self.input.schema.current_schema.as_deref();
        let only_procedures = context.context_kind == super::ContextKind::Exec;
        let only_functions =
            context.suggest_columns && !context.referenced_tables.is_empty() && context.qualifier.is_none();
        let prioritize_oracle = self.db == Some("oracle") && context.statement_kind == SqlStatementKind::Select;
        let prefix_lower = context.prefix.to_lowercase();
        let items = objects
            .iter()
            .filter(|o| {
                o.kind != "sequence"
                    && (!only_procedures || o.kind == "procedure")
                    && (!only_functions || (o.kind == "function" && o.name.to_lowercase().starts_with(&prefix_lower)))
                    && object_matches_context(o, context)
            })
            .map(|o| {
                let qualified_by_context = object_is_qualified_by_context(o, context);
                let in_current = current
                    .zip(o.schema.as_deref())
                    .is_some_and(|(c, s)| normalize_identifier_part(s) == normalize_identifier_part(c));
                let supplied =
                    o.apply_name.as_deref().filter(|s| !s.is_empty()).map(|s| quote_routine_name(s, self.dialect));
                let schema_matches_qualifier = context
                    .qualifier
                    .as_ref()
                    .zip(o.schema.as_ref())
                    .is_some_and(|(q, s)| s.to_lowercase() == q.to_lowercase());
                let apply_name = if qualified_by_context || schema_matches_qualifier {
                    quote_routine_identifier(&o.name, self.dialect)
                } else if let Some(supplied) = supplied {
                    supplied
                } else {
                    match &o.schema {
                        Some(schema) if !in_current => format!(
                            "{}.{}",
                            quote_routine_identifier(schema, self.dialect),
                            quote_routine_identifier(&o.name, self.dialect)
                        ),
                        _ => quote_routine_identifier(&o.name, self.dialect),
                    }
                };
                let location = if o.kind == "trigger" && o.parent_name.is_some() {
                    format!("trigger on {}", o.parent_name.as_deref().unwrap_or(""))
                } else if let Some(parent) = &o.parent_name {
                    format!("{} in {parent}", o.kind)
                } else if let Some(schema) = &o.schema {
                    format!("{} in {schema}", o.kind)
                } else {
                    o.kind.clone()
                };
                let signature = o.signature.as_deref().map(str::trim).filter(|s| !s.is_empty());
                let mut detail_parts = vec![location];
                if let Some(signature) = signature {
                    detail_parts.push(format!("({signature})"));
                }
                if let Some(data_type) = o.data_type.as_deref().filter(|s| !s.is_empty()) {
                    detail_parts.push(format!("[{data_type}]"));
                }
                let schema_boost =
                    if only_functions { o.boost.unwrap_or(0.0).min(1000.0) } else { o.boost.unwrap_or(0.0) };
                let type_boost = routine_type_boost(&o.kind, prioritize_oracle && !only_functions);
                let has_apply_name = o.apply_name.as_deref().is_some_and(|s| !s.is_empty());
                let base_dedupe =
                    (has_apply_name || (self.db == Some("oracle") && o.schema.is_some())).then(|| apply_name.clone());
                let apply = if o.kind == "trigger" || o.kind == "package" {
                    apply_name.clone()
                } else {
                    routine_apply(&apply_name, o.signature.as_deref())
                };
                let mut item = CompletionItem::new(
                    o.name.clone(),
                    ItemKind::Function,
                    compute_boost(&o.name, &context.prefix) + type_boost + schema_boost,
                )
                .detail(detail_parts.join("  "))
                .apply(apply);
                item.info = routine_info(o);
                item.dedupe_key = match signature {
                    Some(signature) => Some(format!("{}({signature})", base_dedupe.as_deref().unwrap_or(&o.name))),
                    None => base_dedupe,
                };
                item.exact_match = Some(!context.prefix.is_empty() && o.name.to_lowercase() == prefix_lower);
                item
            })
            .collect();
        let mut items = self.sorted(items);
        items.truncate(MAX_TABLE_COMPLETION_ITEMS);
        items
    }
}

fn is_builtin(snippet: &Snippet) -> bool {
    snippet.id.starts_with("builtin-")
}

/// `buildSnippetItems` (SC:5018-5051): the body per database
/// (`resolveSqlSnippetBodyForDatabase`), the built-ins' placeholders as `${word}` fields and
/// their keyword case (`sqlFormatter.keywordCase`; only `lower` changes the text).
pub fn snippet_items(prefix: &str, snippets: &[Snippet], case: KeywordCase, db: Option<&str>) -> Vec<CompletionItem> {
    if prefix.is_empty() {
        return Vec::new();
    }
    snippets
        .iter()
        .filter(|s| {
            s.enabled
                && (matches_prefix(&s.prefix, prefix)
                    || (prefix.len() > s.prefix.len() && matches_prefix(&s.label, prefix)))
        })
        .map(|s| {
            let by_prefix = matches_prefix(&s.prefix, prefix);
            let exact_custom = !is_builtin(s) && s.prefix.to_lowercase() == prefix.to_lowercase();
            let resolved = resolve_snippet_body(s, db);
            let lower =
                |text: String| if is_builtin(s) && case == KeywordCase::Lower { text.to_lowercase() } else { text };
            let body = lower(resolved.clone());
            let apply = lower(if is_builtin(s) { builtin_placeholders(&resolved) } else { resolved });
            let boost = compute_boost(&s.prefix, prefix).max(compute_boost(&s.label, prefix))
                + if by_prefix { 4000.0 } else { 0.0 }
                + if exact_custom { EXACT_CUSTOM_SNIPPET_TRIGGER_BOOST } else { 0.0 };
            let mut item = CompletionItem::new(s.label.clone(), ItemKind::Snippet, boost).detail(body).apply(apply);
            item.filter_text = Some(s.prefix.clone());
            item.exact_match = exact_custom.then_some(true);
            item
        })
        .collect()
}

fn preferred_keyword_items(prefix: &str, keywords: &[String], case: KeywordCase) -> Vec<CompletionItem> {
    keywords
        .iter()
        .filter(|k| matches_prefix(k, prefix))
        .enumerate()
        .map(|(index, k)| {
            CompletionItem::new(
                keyword_case(k, case),
                ItemKind::Keyword,
                compute_boost(k, prefix) + 6200.0 - index as f64,
            )
        })
        .collect()
}

fn is_pending_join_keyword(context: &Context) -> bool {
    context.prefix.is_empty()
        && context.preferred_keywords.iter().any(|k| k == "JOIN")
        && context.table_trigger_word.as_deref().is_some_and(|w| JOIN_MODIFIERS.contains(&w))
}

fn existing_aliases(tables: &[ReferencedTable]) -> HashSet<String> {
    tables.iter().filter_map(|t| t.alias.as_ref()).filter(|a| !a.is_empty()).map(|a| a.to_lowercase()).collect()
}

fn collect_schemas_by_table_name(tables: &[&Table]) -> HashMap<String, HashSet<String>> {
    let mut map: HashMap<String, HashSet<String>> = HashMap::new();
    for table in tables {
        map.entry(normalize_identifier_part(&table.name))
            .or_default()
            .insert(normalize_identifier_part(table.schema.as_deref().unwrap_or("")));
    }
    map
}

fn foreign_key_owner(key: &str) -> (String, Option<String>) {
    let mut parts: Vec<&str> = key.split('.').filter(|p| !p.is_empty()).collect();
    let name = parts.pop().map_or_else(|| key.to_string(), str::to_string);
    (name, parts.pop().map(str::to_string))
}

fn qualified_name(name: &str, schema: Option<&str>) -> String {
    match schema.filter(|s| !s.is_empty()) {
        Some(schema) => format!("{schema}.{name}"),
        None => name.to_string(),
    }
}

fn find_completion_table<'t>(tables: &'t [Table], name: &str, schema: Option<&str>) -> Option<&'t Table> {
    let name = normalize_identifier_part(name);
    let schema = schema.filter(|s| !s.is_empty()).map(normalize_identifier_part);
    tables.iter().find(|t| {
        normalize_identifier_part(&t.name) == name
            && (schema.is_none() || t.schema.is_none() || t.schema.as_deref().map(normalize_identifier_part) == schema)
    })
}

/// `normalizeTableName`.
fn normalize_table_name(name: &str) -> String {
    normalize_identifier_part(name.split('.').filter(|p| !p.is_empty()).next_back().unwrap_or(""))
}

pub(crate) fn referenced_table_matches_name(
    table: &ReferencedTable,
    candidate: &str,
    candidate_schema: Option<&str>,
) -> bool {
    if normalize_table_name(&table.name) != normalize_table_name(candidate) {
        return false;
    }
    match (candidate_schema.filter(|s| !s.is_empty()), &table.schema) {
        (Some(c), Some(s)) => normalize_identifier_part(s) == normalize_identifier_part(c),
        _ => true,
    }
}

fn schema_items(prefix: &str, schemas: &[String], dialect: Option<ApplyDialect>) -> Vec<CompletionItem> {
    schemas
        .iter()
        .filter(|s| matches_prefix(s, prefix))
        .take(50)
        .map(|s| {
            CompletionItem::new(s.clone(), ItemKind::Schema, compute_boost(s, prefix) + 700.0)
                .detail("schema")
                .apply(format!("{}.", quote_apply_identifier(s, dialect)))
        })
        .collect()
}

fn routine_apply(apply_name: &str, signature: Option<&str>) -> String {
    let parameters = split_routine_signature_parameters(signature.map(str::trim).unwrap_or(""));
    if parameters.is_empty() {
        return format!("{apply_name}()");
    }
    let fields: Vec<String> = parameters
        .iter()
        .enumerate()
        .map(|(i, p)| format!("${{{}:{}}}", i + 1, p.replace('{', "\\{").replace('}', "\\}")))
        .collect();
    format!("{apply_name}({})", fields.join(", "))
}

fn split_routine_signature_parameters(signature: &str) -> Vec<String> {
    let bytes = signature.as_bytes();
    let mut parameters = Vec::new();
    let (mut start, mut paren, mut bracket, mut quoted) = (0, 0usize, 0usize, false);
    let mut index = 0;
    while index < bytes.len() {
        let ch = bytes[index];
        if ch == b'"' {
            if quoted && bytes.get(index + 1) == Some(&b'"') {
                index += 1;
            } else {
                quoted = !quoted;
            }
        } else if !quoted {
            match ch {
                b'(' => paren += 1,
                b')' if paren > 0 => paren -= 1,
                b'[' => bracket += 1,
                b']' if bracket > 0 => bracket -= 1,
                b',' if paren == 0 && bracket == 0 => {
                    let p = signature[start..index].trim();
                    if !p.is_empty() {
                        parameters.push(p.to_string());
                    }
                    start = index + 1;
                }
                _ => {}
            }
        }
        index += 1;
    }
    let p = signature[start..].trim();
    if !p.is_empty() {
        parameters.push(p.to_string());
    }
    parameters
}

fn routine_info(o: &Routine) -> Option<String> {
    let join =
        |parts: Vec<Option<&str>>| parts.into_iter().flatten().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(".");
    let qualified = if o.parent_name.is_some() {
        join(vec![o.parent_schema.as_deref().or(o.schema.as_deref()), o.parent_name.as_deref(), Some(&o.name)])
    } else {
        join(vec![o.schema.as_deref(), Some(&o.name)])
    };
    let parts: Vec<String> = [
        Some(if qualified.is_empty() { o.name.clone() } else { qualified }),
        o.signature.as_deref().map(|s| s.trim().to_string()),
        o.comment.as_deref().map(|s| s.trim().to_string()),
    ]
    .into_iter()
    .flatten()
    .filter(|p| !p.is_empty())
    .collect();
    (parts.len() > 1).then(|| parts.join("\n"))
}

fn routine_type_boost(kind: &str, prioritize_functions: bool) -> f64 {
    match kind {
        "package" => 1600.0,
        "function" => {
            if prioritize_functions {
                1800.0
            } else {
                900.0
            }
        }
        _ => {
            if prioritize_functions {
                900.0
            } else {
                1800.0
            }
        }
    }
}

fn qualified_table_target(context: &Context) -> Option<(Option<String>, String, String)> {
    let parts = context.qualifier_parts.clone().unwrap_or_else(|| {
        context
            .qualifier
            .as_deref()
            .map(|q| q.split('.').filter(|p| !p.is_empty()).map(str::to_string).collect())
            .unwrap_or_default()
    });
    if parts.len() < 2 {
        return None;
    }
    let table = parts[parts.len() - 1].clone();
    let schema = parts[parts.len() - 2].clone();
    if table.is_empty() || schema.is_empty() {
        return None;
    }
    Some(((parts.len() >= 3).then(|| parts[parts.len() - 3].clone()), schema, table))
}

/// `referencedTableMatchesColumnQualifier`.
pub(crate) fn referenced_table_matches_qualifier(table: &ReferencedTable, context: &Context) -> bool {
    let Some(qualifier) = context.qualifier.as_deref() else { return false };
    let lower = qualifier.to_lowercase();
    if table.alias.as_deref() == Some(qualifier) || table.alias.as_ref().is_some_and(|a| a.to_lowercase() == lower) {
        return true;
    }
    if table.name == qualifier || table.name.to_lowercase() == lower {
        return true;
    }
    let Some((database, schema, name)) = qualified_table_target(context) else { return false };
    if normalize_identifier_part(&table.name) != normalize_identifier_part(&name) {
        return false;
    }
    if let (Some(td), Some(d)) = (&table.database, &database) {
        if normalize_identifier_part(td) != normalize_identifier_part(d) {
            return false;
        }
    }
    table.schema.as_ref().is_none_or(|s| normalize_identifier_part(s) == normalize_identifier_part(&schema))
}

fn completion_qualifier_is_referenced_table(context: &Context) -> bool {
    context.qualifier.is_some()
        && context.referenced_tables.iter().any(|t| referenced_table_matches_qualifier(t, context))
}

fn qualifier_parts_lower(context: &Context) -> (String, Option<String>, Option<String>) {
    let qualifier = context.qualifier.as_deref().unwrap_or("").to_lowercase();
    let parts: Vec<&str> = qualifier.split('.').filter(|p| !p.is_empty()).collect();
    let schema = (parts.len() > 1).then(|| parts[parts.len() - 2].to_string());
    let package = parts.last().map(|p| p.to_string());
    (qualifier.clone(), schema, package)
}

fn object_is_qualified_by_context(o: &Routine, context: &Context) -> bool {
    let (Some(_), Some(parent)) = (&context.qualifier, &o.parent_name) else { return false };
    let (qualifier, schema, package) = qualifier_parts_lower(context);
    let parent = parent.to_lowercase();
    parent == qualifier
        || (package.as_ref().is_some_and(|p| &parent == p)
            && (schema.is_none()
                || o.parent_schema.is_none()
                || o.parent_schema.as_ref().map(|s| s.to_lowercase()) == schema))
}

fn object_matches_context(o: &Routine, context: &Context) -> bool {
    if context.oracle_table_function_context && o.kind != "function" {
        return false;
    }
    if context.qualifier.is_some() {
        let (qualifier, schema, package) = qualifier_parts_lower(context);
        let matched = o.parent_name.as_ref().is_some_and(|p| p.to_lowercase() == qualifier)
            || o.parent_name.as_ref().is_some_and(|p| {
                package.as_ref().is_some_and(|pk| &p.to_lowercase() == pk)
                    && (schema.is_none()
                        || o.parent_schema.is_none()
                        || o.parent_schema.as_ref().map(|s| s.to_lowercase()) == schema)
            })
            || o.schema.as_ref().is_some_and(|s| s.to_lowercase() == qualifier)
            || o.parent_schema.as_ref().is_some_and(|ps| {
                format!("{ps}.{}", o.parent_name.as_deref().unwrap_or("")).to_lowercase() == qualifier
            });
        if matched {
            return matches_prefix(&o.name, &context.prefix);
        }
    }
    matches_prefix(&o.name, &context.prefix)
}

fn oracle_table_function_items(prefix: &str, kc: KeywordCase, fc: KeywordCase) -> Vec<CompletionItem> {
    let table = keyword_case("TABLE", kc);
    let the = keyword_case("THE", kc);
    let xml = function_case("XMLTABLE", fc);
    let json = function_case("JSON_TABLE", fc);
    [
        (table.clone(), "Oracle table function", format!("{table}(${{function_call}})")),
        (the.clone(), "Oracle nested-table expression", format!("{the}(${{subquery}})")),
        (xml.clone(), "XML to relational rows", format!("{xml}(${{xpath}})")),
        (json.clone(), "JSON to relational rows", format!("{json}(${{expr}}, ${{path}})")),
    ]
    .into_iter()
    .filter(|(label, _, _)| matches_prefix(label, prefix))
    .map(|(label, detail, apply)| {
        let boost = compute_boost(&label, prefix) + 600.0;
        CompletionItem::new(label, ItemKind::Function, boost).detail(detail).apply(apply)
    })
    .collect()
}

fn clickhouse_items(prefix: &str, omit_paren: bool, kind: Option<&str>) -> Vec<CompletionItem> {
    search_clickhouse_functions(prefix, 200, kind)
        .into_iter()
        .map(|candidate| {
            let status_penalty = match candidate.definition.status.as_deref() {
                Some("deprecated") => -600.0,
                Some("experimental") => -300.0,
                _ => 0.0,
            };
            let generated_penalty = if candidate.generated { -75.0 } else { 0.0 };
            let mut item = CompletionItem::new(
                candidate.name.clone(),
                ItemKind::Function,
                compute_boost(&candidate.name, prefix) + 300.0 + status_penalty + generated_penalty,
            )
            .detail(candidate.detail())
            .apply(candidate.apply(omit_paren));
            item.info = candidate.definition.description.clone();
            item
        })
        .collect()
}

fn select_alias_items(context: &Context) -> Vec<CompletionItem> {
    context
        .select_aliases
        .iter()
        .filter(|a| matches_prefix(a, &context.prefix))
        .enumerate()
        .map(|(index, a)| {
            CompletionItem::new(a.clone(), ItemKind::Column, compute_boost(a, &context.prefix) + 3500.0 - index as f64)
                .detail("SELECT alias")
        })
        .collect()
}

fn group_by_all_select_alias_item(
    context: &Context,
    alias_items: &[CompletionItem],
    columns: &OrderedMap<Vec<Column>>,
    dialect: Option<ApplyDialect>,
) -> Option<CompletionItem> {
    let non_aggregated: HashSet<String> =
        context.non_aggregated_select_columns.iter().map(|c| c.to_lowercase()).collect();
    let apply_by_name: HashMap<String, String> = non_aggregated_column_items(context, columns, dialect)
        .into_iter()
        .map(|i| (i.label.to_lowercase(), i.apply.clone().unwrap_or(i.label)))
        .collect();
    let mut seen = HashSet::new();
    let safe: Vec<&CompletionItem> = alias_items
        .iter()
        .filter(|i| {
            let key = i.label.to_lowercase();
            non_aggregated.contains(&key) && seen.insert(key)
        })
        .collect();
    if safe.len() < 2 {
        return None;
    }
    let mut item = CompletionItem::new(
        safe.iter().map(|i| i.label.as_str()).collect::<Vec<_>>().join(", "),
        ItemKind::Snippet,
        3650.0,
    )
    .detail("All non-aggregated SELECT aliases")
    .apply(
        safe.iter()
            .map(|i| apply_by_name.get(&i.label.to_lowercase()).cloned().or(i.apply.clone()).unwrap_or(i.label.clone()))
            .collect::<Vec<_>>()
            .join(", "),
    );
    item.dedupe_key = Some("group-by-all-select-aliases".into());
    Some(item)
}

fn non_aggregated_column_items(
    context: &Context,
    columns: &OrderedMap<Vec<Column>>,
    dialect: Option<ApplyDialect>,
) -> Vec<CompletionItem> {
    let set: HashSet<String> = context.non_aggregated_select_columns.iter().map(|c| c.to_lowercase()).collect();
    let mut seen = HashSet::new();
    let mut items: Vec<CompletionItem> = Vec::new();
    for cols in columns.values() {
        for col in column_prefix_candidates(cols, &context.prefix, 256) {
            let key = col.name.to_lowercase();
            if !set.contains(&key) || seen.contains(&key) {
                continue;
            }
            if !context.prefix.is_empty() && !matches_identifier_search(&col.name, &context.prefix) {
                continue;
            }
            seen.insert(key);
            let boost = 2800.0 - items.len() as f64;
            items.push(
                CompletionItem::new(col.name.clone(), ItemKind::Column, boost)
                    .detail("non-aggregated column — required in GROUP BY")
                    .apply(quote_apply_identifier(&col.name, dialect)),
            );
        }
    }
    items
}

fn join_modifier_keyword_items(prefix: &str, case: KeywordCase) -> Vec<CompletionItem> {
    if prefix.is_empty() {
        return Vec::new();
    }
    data()
        .join_modifier_keyword_phrases
        .iter()
        .filter(|k| matches_prefix(k, prefix))
        .map(|k| {
            let label = keyword_case(k, case);
            CompletionItem::new(label.clone(), ItemKind::Keyword, compute_boost(k, prefix) + 1300.0)
                .apply(format!("{label} "))
                .detail("join keyword")
        })
        .collect()
}

fn keyword_items(prefix: &str, context: &Context, db: Option<&str>, case: KeywordCase) -> Vec<CompletionItem> {
    let d = data();
    let is_dml = context.statement_kind.is_dml();
    let show_ddl = !is_dml || context.suggest_tables;
    let signatures = active_function_signatures(db);
    let windows: HashSet<&String> = d.window_functions.iter().collect();
    active_sql_keywords(db)
        .into_iter()
        .filter(|k| {
            if signatures.contains_key(k) && !d.data_type_keywords.contains(k) && !d.dual_role_keywords.contains(k) {
                return false;
            }
            if windows.contains(k) || !matches_prefix(k, prefix) {
                return false;
            }
            !(!show_ddl && is_dml && (d.ddl_only_keywords.contains(k) || d.data_type_keywords.contains(k)))
        })
        .map(|k| {
            let boost = compute_boost(&k, prefix) + if d.high_frequency_keywords.contains(&k) { 100.0 } else { 0.0 };
            CompletionItem::new(keyword_case(&k, case), ItemKind::Keyword, boost)
        })
        .collect()
}

/// `completionColumnPrefixCandidates`.
pub(crate) fn column_prefix_candidates<'c>(columns: &'c [Column], prefix: &str, limit: usize) -> Vec<&'c Column> {
    let normalized = prefix.trim().to_lowercase();
    if prefix.is_empty() || normalized.is_empty() {
        return columns.iter().collect();
    }
    let mut index: Vec<(String, usize)> =
        columns.iter().enumerate().map(|(i, c)| (c.name.trim().to_lowercase(), i)).collect();
    index.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()).then(a.1.cmp(&b.1)));
    let low = index.partition_point(|(name, _)| name.encode_utf16().lt(normalized.encode_utf16()));
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    for (name, i) in &index[low..] {
        if candidates.len() >= limit || !name.starts_with(&normalized) {
            break;
        }
        candidates.push(&columns[*i]);
        seen.insert(*i);
    }
    if candidates.len() < limit {
        for (i, column) in columns.iter().enumerate() {
            if candidates.len() >= limit {
                break;
            }
            if seen.contains(&i) || !matches_identifier_search(&column.name, prefix) {
                continue;
            }
            candidates.push(column);
        }
    }
    candidates
}

fn collect_columns(columns: &OrderedMap<Vec<Column>>, prefix: &str) -> Vec<KeyedColumn> {
    let mut all = Vec::new();
    for (key, cols) in columns.iter() {
        for col in column_prefix_candidates(cols, prefix, 256) {
            all.push(KeyedColumn { column: col.clone(), key: key.clone() });
        }
    }
    all
}

fn normalize_completion_key(key: &str) -> String {
    key.split('.').filter(|p| !p.is_empty()).map(normalize_identifier_part).collect::<Vec<_>>().join(".")
}

fn columns_for_insert_target(context: &Context, columns: &OrderedMap<Vec<Column>>) -> Vec<KeyedColumn> {
    let Some(table) = &context.insert_table else { return Vec::new() };
    let table_key = normalize_identifier_part(table);
    let schema_key = context.insert_schema.as_deref().map(normalize_identifier_part);
    let database_key = context.insert_database.as_deref().map(normalize_identifier_part);
    let qualified_key = context.insert_schema.as_ref().map(|schema| {
        normalize_completion_key(&format!(
            "{}{schema}.{table}",
            context.insert_database.as_ref().map(|d| format!("{d}.")).unwrap_or_default()
        ))
    });
    let matching: Vec<KeyedColumn> = collect_columns(columns, "")
        .into_iter()
        .filter(|c| {
            if normalize_identifier_part(&c.column.table) != table_key {
                return false;
            }
            schema_key.is_none()
                || (database_key.is_none()
                    && c.column.schema.as_deref().map(normalize_identifier_part) == schema_key
                    && c.column.schema.is_some())
                || qualified_key.as_ref().is_some_and(|q| &normalize_completion_key(&c.key) == q)
        })
        .collect();
    if schema_key.is_none() {
        let schemas: HashSet<String> = matching
            .iter()
            .filter_map(|c| c.column.schema.as_ref())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase())
            .collect();
        if schemas.len() > 1 {
            return Vec::new();
        }
    }
    let mut seen = HashSet::new();
    matching.into_iter().filter(|c| seen.insert(c.column.name.clone())).collect()
}

pub(crate) fn apply_referenced_column_aliases(table: &ReferencedTable, columns: Vec<Column>) -> Vec<Column> {
    match &table.column_aliases {
        Some(aliases) if !aliases.is_empty() => columns
            .into_iter()
            .enumerate()
            .map(|(i, mut c)| {
                if let Some(alias) = aliases.get(i).filter(|a| !a.is_empty()) {
                    c.name = alias.clone();
                }
                c
            })
            .collect(),
        _ => columns,
    }
}

fn column_matches_qualified(column: &KeyedColumn, database: Option<&str>, schema: &str, table: &str) -> bool {
    if normalize_identifier_part(&column.column.table) != normalize_identifier_part(table) {
        return false;
    }
    if database.is_none()
        && column
            .column
            .schema
            .as_deref()
            .is_some_and(|s| normalize_identifier_part(s) == normalize_identifier_part(schema))
    {
        return true;
    }
    let key = format!("{}{schema}.{table}", database.map(|d| format!("{d}.")).unwrap_or_default());
    normalize_completion_key(&column.key) == normalize_completion_key(&key)
}

fn column_matches_referenced(column: &KeyedColumn, table: &ReferencedTable) -> bool {
    if normalize_identifier_part(&column.column.table) != normalize_identifier_part(&table.name) {
        return false;
    }
    match &table.schema {
        None => true,
        Some(schema) => column_matches_qualified(column, table.database.as_deref(), schema, &table.name),
    }
}

fn completion_columns_for_referenced(table: &ReferencedTable, columns: &[KeyedColumn]) -> Vec<KeyedColumn> {
    let matched: Vec<KeyedColumn> = columns.iter().filter(|c| column_matches_referenced(c, table)).cloned().collect();
    let keys: Vec<String> = matched.iter().map(|c| c.key.clone()).collect();
    let aliased = apply_referenced_column_aliases(table, matched.into_iter().map(|c| c.column).collect());
    aliased
        .into_iter()
        .zip(keys)
        .map(|(mut column, key)| {
            if table.alias.is_some() {
                column.source_alias = table.alias.clone();
                column.source_qualifier_sql = table.alias_sql.clone();
            }
            KeyedColumn { column, key }
        })
        .collect()
}

/// `columnsForReferencedTable`.
pub(crate) fn columns_for_referenced_table(table: &ReferencedTable, columns: &OrderedMap<Vec<Column>>) -> Vec<Column> {
    let keys: Vec<String> = match &table.schema {
        Some(schema) => [
            table.database.as_ref().map(|d| format!("{d}.{schema}.{}", table.name)),
            Some(format!("{schema}.{}", table.name)),
            Some(table.name.clone()),
        ]
        .into_iter()
        .flatten()
        .collect(),
        None => vec![table.name.clone()],
    };
    for key in keys {
        if let Some(found) = columns.get(&key) {
            return apply_referenced_column_aliases(table, found.clone());
        }
    }
    Vec::new()
}

fn foreign_keys_for_referenced_table<'f>(
    table: &ReferencedTable,
    fks: &'f OrderedMap<Vec<ForeignKey>>,
) -> &'f [ForeignKey] {
    let keys: Vec<String> = match &table.schema {
        Some(schema) => [
            table.database.as_ref().map(|d| format!("{d}.{schema}.{}", table.name)),
            Some(format!("{schema}.{}", table.name)),
            Some(table.name.clone()),
        ]
        .into_iter()
        .flatten()
        .collect(),
        None => vec![table.name.clone()],
    };
    keys.iter().find_map(|k| fks.get(k)).map_or(&[], Vec::as_slice)
}

fn has_matching_referenced_column_prefix(context: &Context, columns: &OrderedMap<Vec<Column>>) -> bool {
    if !context.suggest_columns || context.prefix.is_empty() || context.referenced_tables.is_empty() {
        return false;
    }
    context
        .referenced_tables
        .iter()
        .any(|t| !column_prefix_candidates(&columns_for_referenced_table(t, columns), &context.prefix, 1).is_empty())
}

fn column_items(
    context: &Context,
    columns: &OrderedMap<Vec<Column>>,
    dialect: Option<ApplyDialect>,
) -> Vec<CompletionItem> {
    let all = collect_columns(columns, &context.prefix);
    let relevant: Vec<KeyedColumn> = if context.insert_table.is_some() {
        columns_for_insert_target(context, columns)
    } else if context.qualifier.is_some() {
        let related: Vec<&ReferencedTable> =
            context.referenced_tables.iter().filter(|t| referenced_table_matches_qualifier(t, context)).collect();
        let found: Vec<KeyedColumn> = related.iter().flat_map(|t| completion_columns_for_referenced(t, &all)).collect();
        match qualified_table_target(context) {
            Some((database, schema, table)) if related.is_empty() => all
                .iter()
                .filter(|c| column_matches_qualified(c, database.as_deref(), &schema, &table))
                .cloned()
                .collect(),
            _ => found,
        }
    } else if !context.referenced_tables.is_empty() {
        context.referenced_tables.iter().flat_map(|t| completion_columns_for_referenced(t, &all)).collect()
    } else {
        all
    };
    let mut name_count: HashMap<String, usize> = HashMap::new();
    for c in &relevant {
        *name_count.entry(normalize_identifier_part(&c.column.name)).or_default() += 1;
    }
    let qualify_all =
        context.qualifier.is_none() && context.insert_table.is_none() && context.referenced_tables.len() > 1;
    let mut seen = HashSet::new();
    let mut unique: Vec<(KeyedColumn, String)> = Vec::new();
    for c in relevant {
        let count = name_count.get(&normalize_identifier_part(&c.column.name)).copied().unwrap_or(0);
        if count > 1 || qualify_all {
            let qualifier = c
                .column
                .source_qualifier_sql
                .clone()
                .or(c.column.source_alias.clone())
                .unwrap_or_else(|| c.column.table.clone());
            let label = format!("{qualifier}.{}", c.column.name);
            if !seen.insert(normalize_completion_key(&label)) {
                continue;
            }
            unique.push((c, label));
        } else {
            if !seen.insert(normalize_identifier_part(&c.column.name)) {
                continue;
            }
            let label = c.column.name.clone();
            unique.push((c, label));
        }
    }
    let relevance =
        if !context.referenced_tables.is_empty() || context.qualifier.is_some() || context.insert_table.is_some() {
            2000.0
        } else {
            0.0
        };
    let mut ranked: Vec<(usize, f64, &KeyedColumn, &String)> = unique
        .iter()
        .enumerate()
        .filter(|(_, (c, label))| {
            matches_identifier_search(&c.column.name, &context.prefix)
                || matches_identifier_search(label, &context.prefix)
        })
        .map(|(index, (c, label))| {
            let key_boost = if is_key_column(&c.column.name) { 500.0 } else { 0.0 };
            let score = identifier_match_score(&c.column.name, &context.prefix)
                .max(identifier_match_score(label, &context.prefix));
            (index, score + key_boost + relevance, c, label)
        })
        .collect();
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
    let limit = if context.insert_table.is_some() || context.prefix.is_empty() {
        50
    } else if context.qualifier.is_some() {
        30
    } else {
        20
    };
    ranked.truncate(limit);
    let batch_mode = if context.insert_table.is_some() {
        Some(BatchSelectionMode::Insert)
    } else if context.statement_kind == SqlStatementKind::Select && context.select_list_column_context {
        Some(BatchSelectionMode::Select)
    } else {
        None
    };
    ranked
        .into_iter()
        .map(|(_, boost, c, label)| {
            let mut item = CompletionItem::new(label.clone(), ItemKind::Column, boost).detail(column_detail(&c.column));
            item.filter_text = (label != &c.column.name).then(|| c.column.name.clone());
            item.info = column_info(&c.column);
            item.apply = Some(column_apply(&c.column, label, context, dialect));
            item.batch_selection_mode = batch_mode;
            if batch_mode == Some(BatchSelectionMode::Select) {
                if let Some(q) = &context.qualifier {
                    let parts = context
                        .qualifier_parts
                        .clone()
                        .unwrap_or_else(|| q.split('.').filter(|p| !p.is_empty()).map(str::to_string).collect());
                    item.batch_selection_qualifier =
                        Some(parts.iter().map(|p| quote_apply_identifier(p, dialect)).collect::<Vec<_>>().join("."));
                }
            }
            item
        })
        .collect()
}

fn column_apply(column: &Column, label: &str, context: &Context, dialect: Option<ApplyDialect>) -> String {
    if context.qualifier.is_some() || label == column.name || !label.contains('.') {
        return quote_apply_identifier(&column.name, dialect);
    }
    let qualifier = column
        .source_qualifier_sql
        .clone()
        .unwrap_or_else(|| quote_apply_identifier(column.source_alias.as_deref().unwrap_or(&column.table), dialect));
    format!("{qualifier}.{}", quote_apply_identifier(&column.name, dialect))
}

fn is_key_column(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower == "id" || lower.ends_with("_id")
}

fn column_detail(column: &Column) -> String {
    let table = match &column.schema {
        Some(s) if !s.is_empty() => format!("{s}.{}", column.table),
        _ => column.table.clone(),
    };
    let mut detail = match column.data_type.as_deref().filter(|d| !d.is_empty()) {
        Some(data_type) => format!("{table}  [{data_type}]"),
        None => table,
    };
    if column.is_nullable == Some(false) {
        detail.push_str("  NOT NULL");
    }
    if let Some(comment) = column.comment.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        detail.push_str(&format!("  -- {comment}"));
    }
    detail
}

fn column_info(column: &Column) -> Option<String> {
    let comment = column.comment.as_deref().map(str::trim).filter(|c| !c.is_empty());
    let has_type = column.data_type.as_deref().is_some_and(|d| !d.is_empty());
    if !has_type && column.is_nullable.is_none() && comment.is_none() {
        return None;
    }
    let title = match &column.schema {
        Some(s) if !s.is_empty() => format!("{s}.{}.{}", column.table, column.name),
        _ => format!("{}.{}", column.table, column.name),
    };
    let mut lines = vec![title];
    if has_type {
        lines.push(format!("Type: {}", column.data_type.as_deref().unwrap_or("")));
    }
    match column.is_nullable {
        Some(false) => lines.push("Nullable: no".into()),
        Some(true) => lines.push("Nullable: yes".into()),
        None => {}
    }
    if let Some(comment) = comment {
        lines.push(format!("Comment: {comment}"));
    }
    Some(lines.join("\n"))
}

fn insert_all_column_items(
    context: &Context,
    columns: &OrderedMap<Vec<Column>>,
    t: &Translations,
    dialect: Option<ApplyDialect>,
    case: KeywordCase,
) -> Vec<CompletionItem> {
    let Some(table) = &context.insert_table else { return Vec::new() };
    let cols: Vec<Column> = star::unique_columns_by_name(
        columns_for_insert_target(context, columns).into_iter().map(|c| c.column).collect(),
    );
    if cols.is_empty() {
        return Vec::new();
    }
    let label = format!("{table}.*");
    let reference =
        ReferencedTable { name: table.clone(), schema: context.insert_schema.clone(), ..Default::default() };
    if !star::select_all_matches_prefix(&label, &reference, &cols, &context.prefix) {
        return Vec::new();
    }
    let list = cols.iter().map(|c| quote_apply_identifier(&c.name, dialect)).collect::<Vec<_>>().join(", ");
    let values_keyword = keyword_case("VALUES", case);
    let values = (1..=cols.len()).map(|i| format!("${{{i}:value}}")).collect::<Vec<_>>().join(", ");
    let preview = format!("{list}) {values_keyword} ({})", vec!["value"; cols.len()].join(", "));
    let count = t.star_expansion_columns.replace("{count}", &cols.len().to_string());
    let mut item = CompletionItem::new(
        label.clone(),
        ItemKind::Snippet,
        2450.0 + star::select_all_prefix_boost(&label, &reference, &cols, &context.prefix),
    )
    .detail(format!("{count}: {}", star::preview(&preview)))
    .apply(format!("{list}) {values_keyword} ({values})"));
    item.insert_all_columns = Some(InsertAllColumns { columns: list, count: cols.len() });
    vec![item]
}

fn comparison_value_items(
    context: &Context,
    columns: &OrderedMap<Vec<Column>>,
    t: &Translations,
    case: KeywordCase,
) -> Vec<CompletionItem> {
    let name = context.comparison_left_column.as_deref().unwrap_or("");
    let parts: Vec<&str> = name.split('.').collect();
    let unqualified = if parts.len() > 1 { parts[parts.len() - 1] } else { name };
    let qualifier = (parts.len() > 1).then(|| parts[0]);
    let resolved = qualifier.and_then(|q| {
        context
            .referenced_tables
            .iter()
            .find(|r| r.alias.as_ref().is_some_and(|a| a.to_lowercase() == q.to_lowercase()))
            .map(|r| r.name.to_lowercase())
    });
    let mut data_type: Option<String> = None;
    'outer: for cols in columns.values() {
        for col in column_prefix_candidates(cols, unqualified, 256) {
            if col.name.to_lowercase() != unqualified.to_lowercase() {
                continue;
            }
            match qualifier {
                Some(q) => {
                    let q = q.to_lowercase();
                    if col.table.to_lowercase() == q
                        || col.schema.as_ref().is_some_and(|s| s.to_lowercase() == q)
                        || Some(col.table.to_lowercase()) == resolved
                    {
                        data_type = col.data_type.clone();
                        if data_type.as_deref().is_some_and(|d| !d.is_empty()) {
                            break 'outer;
                        }
                        break;
                    }
                }
                None => {
                    data_type = col.data_type.clone();
                    if data_type.as_deref().is_some_and(|d| !d.is_empty()) {
                        break 'outer;
                    }
                    break;
                }
            }
        }
    }
    let mut items = vec![
        CompletionItem::new(keyword_case("NULL", case), ItemKind::Keyword, 1300.0).detail(t.null_value.clone()),
        CompletionItem::new(keyword_case("IS NULL", case), ItemKind::Keyword, 1250.0).detail(t.is_null.clone()),
        CompletionItem::new(keyword_case("IS NOT NULL", case), ItemKind::Keyword, 1200.0).detail(t.is_not_null.clone()),
    ];
    let Some(dt) = data_type.filter(|d| !d.is_empty()).map(|d| d.to_lowercase()) else { return items };
    let prefix = &context.prefix;
    if (dt.contains("char") || dt.contains("text")) && (matches_prefix("''", prefix) || prefix.is_empty()) {
        items.push(
            CompletionItem::new("''", ItemKind::Snippet, 1800.0).detail(t.string_literal.clone()).apply("'${value}'"),
        );
    }
    let numeric = ["int", "decimal", "numeric", "float", "real", "money"].iter().any(|k| dt.contains(k));
    if numeric && (matches_prefix("0", prefix) || prefix.is_empty()) {
        items.push(
            CompletionItem::new("0", ItemKind::Snippet, 1750.0).detail(t.numeric_literal.clone()).apply("${1:value}"),
        );
    }
    if dt == "bit" || dt == "boolean" || dt == "bool" {
        items.push(
            CompletionItem::new(keyword_case("TRUE", case), ItemKind::Keyword, 1700.0).detail(t.boolean_value.clone()),
        );
        items.push(
            CompletionItem::new(keyword_case("FALSE", case), ItemKind::Keyword, 1650.0).detail(t.boolean_value.clone()),
        );
    }
    items
}

fn referenced_alias_items(context: &Context, t: &Translations) -> Vec<CompletionItem> {
    let mut seen = HashSet::new();
    let mut items: Vec<CompletionItem> = Vec::new();
    for reference in &context.referenced_tables {
        let Some(alias) = reference.alias.as_deref().map(str::trim).filter(|a| !a.is_empty()) else { continue };
        if !matches_identifier_search(alias, &context.prefix) || !seen.insert(normalize_identifier_part(alias)) {
            continue;
        }
        let table = match &reference.schema {
            Some(s) => format!("{s}.{}", reference.name),
            None => reference.name.clone(),
        };
        let boost = 20000.0 + identifier_match_score(alias, &context.prefix) - items.len() as f64;
        items.push(
            CompletionItem::new(alias, ItemKind::Text, boost)
                .detail(format!("{} · {table}", t.table_alias))
                .apply(reference.alias_sql.clone().unwrap_or_else(|| alias.to_string())),
        );
    }
    items
}

fn alias_items(context: &Context, db: Option<&str>, case: KeywordCase) -> Vec<CompletionItem> {
    let mut seen = existing_aliases(&context.referenced_tables);
    let mut items: Vec<CompletionItem> = Vec::new();
    for reference in &context.referenced_tables {
        if reference.alias.is_some() {
            continue;
        }
        if !context.prefix.is_empty() && !matches_prefix(&reference.name, &context.prefix) {
            continue;
        }
        let candidate = generate_alias(&reference.name, &seen);
        if candidate.is_empty() || seen.contains(&candidate.to_lowercase()) {
            continue;
        }
        seen.insert(candidate.to_lowercase());
        let boost = 1600.0 - items.len() as f64;
        items.push(
            CompletionItem::new(candidate.clone(), ItemKind::Snippet, boost)
                .detail(format!("alias for {}", reference.name))
                .apply(alias_completion_apply(&candidate, db, case)),
        );
    }
    items
}

fn format_table_alias_apply(table: &str, alias: &str, db: Option<&str>, case: KeywordCase) -> String {
    if alias.is_empty() {
        table.to_string()
    } else if is_oracle_like(db) {
        format!("{table} {alias}")
    } else {
        format!("{table} {} {alias}", keyword_case("AS", case))
    }
}

fn alias_completion_apply(alias: &str, db: Option<&str>, case: KeywordCase) -> String {
    if is_oracle_like(db) {
        format!("{alias} ")
    } else {
        format!("{} {alias} ", keyword_case("AS", case))
    }
}

fn alias_conflicts(candidate: &str, existing: &HashSet<String>) -> bool {
    let lower = candidate.to_lowercase();
    existing.contains(&lower) || super::context::is_unsafe_alias(&lower)
}

fn generate_alias(table: &str, existing: &HashSet<String>) -> String {
    let candidates = alias_candidates(table);
    if let Some(found) = candidates.iter().filter(|c| !c.is_empty()).find(|c| !alias_conflicts(c, existing)) {
        return found.clone();
    }
    let fallback = candidates.iter().find(|c| !c.is_empty()).cloned().unwrap_or_else(|| "tb".to_string());
    (2..100).map(|i| format!("{fallback}{i}")).find(|c| !alias_conflicts(c, existing)).unwrap_or(fallback)
}

fn generate_table_completion_alias(table: &str, existing: &HashSet<String>) -> String {
    for candidate in alias_candidates(table).into_iter().filter(|c| !c.is_empty()) {
        if super::context::is_unsafe_alias(&candidate.to_lowercase()) {
            continue;
        }
        if !existing.contains(&candidate.to_lowercase()) {
            return candidate;
        }
        if let Some(numbered) = (2..100).map(|i| format!("{candidate}{i}")).find(|c| !alias_conflicts(c, existing)) {
            return numbered;
        }
    }
    generate_alias(table, existing)
}

fn alias_candidates(table: &str) -> Vec<String> {
    let parts = super::ranking::identifier_words(table);
    let mut candidates = Vec::new();
    if parts.len() > 1 {
        let initials: String = parts.iter().filter_map(|p| p.chars().next()).collect();
        if initials.chars().count() >= 2 {
            candidates.push(initials);
        }
        candidates.push(parts[0].chars().take(2).collect());
        candidates.push(parts[0].chars().take(3).collect());
    } else {
        let name = parts.first().cloned().unwrap_or_else(|| {
            table.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
        });
        let chars: Vec<char> = name.chars().collect();
        let consonants: Vec<char> =
            chars.iter().skip(1).copied().filter(|c| c.is_ascii_lowercase() && !"aeiou".contains(*c)).collect();
        if chars.len() <= 3 {
            candidates.push(name.clone());
        }
        if chars.len() >= 2 && !consonants.is_empty() {
            candidates.push(format!("{}{}", chars[0], consonants[0]));
        }
        if chars.len() >= 2 {
            candidates.push(chars[..2].iter().collect());
        }
        if chars.len() >= 3 && consonants.len() >= 2 {
            candidates.push(format!("{}{}{}", chars[0], consonants[0], consonants[1]));
        }
        if chars.len() >= 3 {
            candidates.push(chars[..3].iter().collect());
        }
    }
    candidates
}

// ---------------------------------------------------------------------------------------------
// JOIN conditions (SC:4692-5012)
// ---------------------------------------------------------------------------------------------

fn join_condition_items(
    context: &Context,
    columns: &OrderedMap<Vec<Column>>,
    fks: &OrderedMap<Vec<ForeignKey>>,
    dialect: Option<ApplyDialect>,
    case: KeywordCase,
) -> Vec<CompletionItem> {
    let refs = &context.referenced_tables;
    if refs.len() < 2 {
        return Vec::new();
    }
    let latest = &refs[refs.len() - 1];
    let mut items = Vec::new();
    for previous in &refs[..refs.len() - 1] {
        let previous_columns = columns_for_referenced_table(previous, columns);
        let latest_columns = columns_for_referenced_table(latest, columns);
        if !fks.is_empty() {
            items.extend(directional_fk_items(
                previous,
                latest,
                foreign_keys_for_referenced_table(previous, fks),
                &context.prefix,
                dialect,
                case,
            ));
            items.extend(directional_fk_items(
                latest,
                previous,
                foreign_keys_for_referenced_table(latest, fks),
                &context.prefix,
                dialect,
                case,
            ));
        }
        items.extend(heuristic_join_items(
            previous,
            &previous_columns,
            latest,
            &latest_columns,
            &context.prefix,
            dialect,
            case,
        ));
    }
    items
}

fn refs(table: &ReferencedTable, dialect: Option<ApplyDialect>) -> (String, String) {
    let display = table.alias.clone().filter(|a| !a.is_empty()).unwrap_or_else(|| table.name.clone());
    let apply =
        table.alias.clone().filter(|a| !a.is_empty()).unwrap_or_else(|| quote_apply_identifier(&table.name, dialect));
    (display, apply)
}

fn join_part(
    left: &ReferencedTable,
    left_column: &str,
    right: &ReferencedTable,
    right_column: &str,
    dialect: Option<ApplyDialect>,
) -> (String, String) {
    let (ld, la) = refs(left, dialect);
    let (rd, ra) = refs(right, dialect);
    (
        format!("{ld}.{left_column} = {rd}.{right_column}"),
        format!(
            "{la}.{} = {ra}.{}",
            quote_apply_identifier(left_column, dialect),
            quote_apply_identifier(right_column, dialect)
        ),
    )
}

fn directional_fk_items(
    owner: &ReferencedTable,
    referenced: &ReferencedTable,
    fks: &[ForeignKey],
    prefix: &str,
    dialect: Option<ApplyDialect>,
    case: KeywordCase,
) -> Vec<CompletionItem> {
    let mut groups: OrderedMap<Vec<&ForeignKey>> = OrderedMap::new();
    for fk in fks.iter().filter(|fk| referenced_table_matches_name(referenced, &fk.ref_table, fk.ref_schema.as_deref()))
    {
        let name = if fk.name.is_empty() {
            format!("{}->{}.{}", fk.column, fk.ref_table, fk.ref_column)
        } else {
            fk.name.clone()
        };
        let key = format!("{name}:{}", fk.ref_table);
        let mut group = groups.get(&key).cloned().unwrap_or_default();
        group.push(fk);
        groups.insert(key, group);
    }
    let joiner = keyword_joiner(case);
    let mut items = Vec::new();
    for group in groups.values() {
        let parts: Vec<(String, String)> =
            group.iter().map(|fk| join_part(owner, &fk.column, referenced, &fk.ref_column, dialect)).collect();
        let label = parts.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(joiner);
        if label.is_empty() || (!prefix.is_empty() && !matches_prefix(&label, prefix)) {
            continue;
        }
        let detail = if group.len() > 1 {
            "JOIN condition from composite foreign key"
        } else {
            "JOIN condition from foreign key"
        };
        items.push(
            CompletionItem::new(label, ItemKind::Snippet, 3200.0 + group.len() as f64)
                .detail(detail)
                .apply(parts.iter().map(|p| p.1.as_str()).collect::<Vec<_>>().join(joiner)),
        );
    }
    items
}

fn index_by_lower_name(columns: &[Column]) -> OrderedMap<Vec<&Column>> {
    let mut index: OrderedMap<Vec<&Column>> = OrderedMap::new();
    for c in columns {
        let key = c.name.to_lowercase();
        let mut list = index.get(&key).cloned().unwrap_or_default();
        list.push(c);
        index.insert(key, list);
    }
    index
}

fn normalize_join_type(data_type: Option<&str>) -> Option<String> {
    let t = data_type.filter(|d| !d.is_empty())?.to_lowercase();
    if super::js_regex!(r"\b(uuid|uniqueidentifier)\b").is_match(&t) {
        return Some("uuid".into());
    }
    if super::js_regex!(
        r"\b(bigint|int8|integer|int|int4|smallint|int2|tinyint|serial|bigserial|number|numeric|decimal)\b"
    )
    .is_match(&t)
    {
        return Some("number".into());
    }
    if super::js_regex!(r"\b(char|text|clob|string|varchar|nvarchar|nchar|uuid)\b").is_match(&t) {
        return Some("text".into());
    }
    if super::js_regex!(r"\b(bool|boolean|bit)\b").is_match(&t) {
        return Some("boolean".into());
    }
    if super::js_regex!(r"\b(date|time|timestamp|datetime)\b").is_match(&t) {
        return Some("temporal".into());
    }
    let stripped = super::js_regex!(r"\(.+\)").replace(&t, "").trim().to_string();
    (!stripped.is_empty()).then_some(stripped)
}

fn types_compatible(left: &Column, right: &Column) -> bool {
    match (normalize_join_type(left.data_type.as_deref()), normalize_join_type(right.data_type.as_deref())) {
        (Some(l), Some(r)) => l == r,
        _ => true,
    }
}

fn singular_table_name(name: &str) -> String {
    let lower = name.to_lowercase();
    let n = lower.chars().count();
    let cut = |k: usize| lower.chars().take(n - k).collect::<String>();
    if lower.ends_with("ies") && n > 3 {
        return format!("{}y", cut(3));
    }
    if lower.ends_with("ives") && n > 4 {
        return format!("{}f", cut(4));
    }
    if lower.ends_with("ves") && n > 3 {
        let stem = cut(3);
        return if stem.ends_with("el") || stem.ends_with("lf") { format!("{stem}fe") } else { format!("{stem}f") };
    }
    if lower.ends_with("ses") && n > 3 {
        let stem = cut(2);
        if ["s", "x", "z", "ch", "sh"].iter().any(|s| stem.ends_with(s)) {
            return stem;
        }
    }
    if (lower.ends_with("xes") && n > 3) || (lower.ends_with("ches") && n > 4) || (lower.ends_with("shes") && n > 4) {
        return cut(2);
    }
    if lower.ends_with("ices") && n > 4 {
        let stem = cut(4);
        return match stem.as_str() {
            "ind" => "index".into(),
            "append" => "appendix".into(),
            _ => format!("{stem}ex"),
        };
    }
    if lower.ends_with("men") && n > 3 {
        return format!("{lower}um");
    }
    if lower == "children" {
        return "child".into();
    }
    if lower == "people" {
        return "person".into();
    }
    if lower == "data" {
        return lower;
    }
    if lower.ends_with('s') && !lower.ends_with("ss") && n > 1 {
        return cut(1);
    }
    lower
}

fn heuristic_join_items(
    left: &ReferencedTable,
    left_columns: &[Column],
    right: &ReferencedTable,
    right_columns: &[Column],
    prefix: &str,
    dialect: Option<ApplyDialect>,
    case: KeywordCase,
) -> Vec<CompletionItem> {
    let left_key = singular_table_name(&left.name);
    let right_key = singular_table_name(&right.name);
    let left_by = index_by_lower_name(left_columns);
    let right_by = index_by_lower_name(right_columns);
    let first = |index: &OrderedMap<Vec<&Column>>, key: &str| -> Option<Column> {
        index.get(key).and_then(|v| v.first()).map(|c| (*c).clone())
    };
    let mut emitted = HashSet::new();
    let mut items = Vec::new();
    let mut add = |l: Option<Column>, r: Option<Column>, boost: f64, items: &mut Vec<CompletionItem>| {
        let (Some(l), Some(r)) = (l, r) else { return };
        if !types_compatible(&l, &r) || !emitted.insert(format!("{}:{}", l.name.to_lowercase(), r.name.to_lowercase()))
        {
            return;
        }
        let (label, apply) = join_part(left, &l.name, right, &r.name, dialect);
        if !prefix.is_empty() && !matches_prefix(&label, prefix) {
            return;
        }
        items.push(CompletionItem::new(label, ItemKind::Snippet, boost).detail("JOIN condition").apply(apply));
    };
    let left_id = first(&left_by, "id");
    let right_id = first(&right_by, "id");
    add(left_id.clone(), first(&right_by, &format!("{left_key}_id")), 2300.0, &mut items);
    add(first(&left_by, &format!("{right_key}_id")), right_id.clone(), 2300.0, &mut items);
    for (name, matches) in left_by.iter() {
        if name == "id" {
            continue;
        }
        if let Some(r) = right_by.get(name).and_then(|v| v.first()) {
            add(
                matches.first().map(|c| (*c).clone()),
                Some((*r).clone()),
                if name.ends_with("_id") { 2000.0 } else { 1700.0 },
                &mut items,
            );
        }
    }
    if left_key == right_key {
        add(first(&left_by, "parent_id"), right_id.clone(), 2100.0, &mut items);
        add(left_id.clone(), first(&right_by, "parent_id"), 2100.0, &mut items);
    }
    for audit in ["created_by", "modified_by", "owned_by"] {
        add(left_id.clone(), first(&right_by, audit), 1800.0, &mut items);
        add(first(&left_by, audit), right_id.clone(), 1800.0, &mut items);
    }
    for c in left_columns {
        let n = c.name.to_lowercase();
        if n != "id" && n.ends_with("_id") {
            add(Some(c.clone()), right_id.clone(), 1650.0, &mut items);
        }
    }
    for c in right_columns {
        let n = c.name.to_lowercase();
        if n != "id" && n.ends_with("_id") {
            add(left_id.clone(), Some(c.clone()), 1650.0, &mut items);
        }
    }
    // Composite heuristic (SC:4884).
    let mut candidates: Vec<(bool, Column, Column)> = Vec::new();
    if let (Some(lid), Some(fk)) = (&left_id, first(&right_by, &format!("{left_key}_id"))) {
        if types_compatible(lid, &fk) {
            candidates.push((true, lid.clone(), fk));
        }
    }
    if let (Some(rid), Some(fk)) = (&right_id, first(&left_by, &format!("{right_key}_id"))) {
        if types_compatible(&fk, rid) {
            candidates.push((false, rid.clone(), fk));
        }
    }
    if !candidates.is_empty() {
        let scope: Vec<(Column, Column)> = left_columns
            .iter()
            .filter_map(|l| {
                let name = l.name.to_lowercase();
                let r = right_by.get(&name).and_then(|v| v.first())?;
                let likely = name != "id"
                    && (name.ends_with("_id")
                        || ["tenant", "tenant_id", "account_id", "workspace_id", "organization_id", "org_id"]
                            .contains(&name.as_str()));
                (likely && types_compatible(l, r)).then(|| (l.clone(), (*r).clone()))
            })
            .take(2)
            .collect();
        if !scope.is_empty() {
            let joiner = keyword_joiner(case);
            for (parent_left, parent_id, child_fk) in candidates.into_iter().take(2) {
                let mut parts: Vec<(String, String)> =
                    scope.iter().map(|(l, r)| join_part(left, &l.name, right, &r.name, dialect)).collect();
                parts.push(if parent_left {
                    join_part(left, &parent_id.name, right, &child_fk.name, dialect)
                } else {
                    join_part(left, &child_fk.name, right, &parent_id.name, dialect)
                });
                let label = parts.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(joiner);
                if !prefix.is_empty() && !matches_prefix(&label, prefix) {
                    continue;
                }
                items.push(
                    CompletionItem::new(label, ItemKind::Snippet, 2400.0 + parts.len() as f64)
                        .detail("Likely composite JOIN condition")
                        .apply(parts.iter().map(|p| p.1.as_str()).collect::<Vec<_>>().join(joiner)),
                );
            }
        }
    }
    items
}
