//! The ER diagram model: tables, relationships, search, the default grid layout, Join SQL and
//! Vue's `localeCompare` order. Pure (no GPUI types). Mirrors `lib/diagram/erDiagram.ts`
//! (`ED:` lines are cited per function) and `types/diagram.ts`; recorded by
//! `scripts/gpui/diagram-parity.mjs` into `tests/fixtures/diagram-parity.json`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

use dbx_core::types::{ColumnInfo, ForeignKeyInfo, IndexInfo};
use serde::{Deserialize, Serialize};

/// `DiagramRelationship.sourceCardinality` / `targetCardinality`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cardinality {
    #[serde(rename = "1")]
    One,
    #[serde(rename = "N")]
    Many,
}

/// `DiagramRelationship.kind` (`types/diagram.ts:56`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RelationshipKind {
    #[serde(rename = "foreign-key")]
    ForeignKey,
    #[serde(rename = "custom")]
    Custom,
    #[serde(rename = "inferred")]
    Inferred,
}

/// `DiagramTable` (`ED:17-39`) without the P4.6 draft and pending fields. (`PartialEq` is not derived:
/// `dbx_core`'s `ColumnInfo`, `IndexInfo` and `ForeignKeyInfo` do not implement it and this plan
/// leaves `dbx-core` alone.)
#[derive(Clone, Debug)]
pub struct DiagramTable {
    pub name: String,
    pub schema: Option<String>,
    pub columns: Vec<ColumnInfo>,
    pub foreign_keys: Vec<ForeignKeyInfo>,
    pub indexes: Vec<IndexInfo>,
}

impl DiagramTable {
    /// The schema as Vue's truthiness test reads it: `None` and `""` are both "no schema".
    fn schema_str(&self) -> &str {
        self.schema.as_deref().unwrap_or("")
    }

    /// `diagramTableId(table, multi_schema)`.
    pub fn id(&self, multi_schema: bool) -> String {
        diagram_table_id(&self.name, self.schema.as_deref(), multi_schema)
    }
}

/// `DiagramPosition` (`ED:107`). Scene units are design px at zoom 1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DiagramPosition {
    pub x: f64,
    pub y: f64,
}

/// `DiagramRelationship` (`ED:79-89`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagramRelationship {
    pub id: String,
    pub name: String,
    pub kind: RelationshipKind,
    pub source_table: String,
    pub source_column: String,
    pub target_table: String,
    pub target_column: String,
    pub source_cardinality: Cardinality,
    pub target_cardinality: Cardinality,
}

/// `CustomDiagramRelationship` (`ED:91-100`): the stored form, without `kind`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomRelationship {
    pub id: String,
    pub name: String,
    pub source_table: String,
    pub source_column: String,
    pub target_table: String,
    pub target_column: String,
    pub source_cardinality: Cardinality,
    pub target_cardinality: Cardinality,
}

/// `LayerLayoutMode` (`types/diagram.ts:73`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayerLayoutMode {
    Free,
    /// A stored layer without `layoutMode` loads as `auto` (`layer-store.ts:152-155`).
    #[default]
    Auto,
}

fn yes() -> bool {
    true
}

/// A stored `layoutMode: null` reads as `auto` like a missing one (`layoutMode ?? "auto"`).
fn layout_mode_or_auto<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<LayerLayoutMode, D::Error> {
    Ok(Option::<LayerLayoutMode>::deserialize(deserializer)?.unwrap_or_default())
}

/// `DiagramLayer` (`types/diagram.ts:75-87`). Missing optional fields read as in Vue's `loadLayers`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagramLayer {
    pub id: String,
    pub name: String,
    pub color: String,
    #[serde(default)]
    pub table_names: Vec<String>,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default = "yes")]
    pub visible: bool,
    #[serde(default, deserialize_with = "layout_mode_or_auto")]
    pub layout_mode: LayerLayoutMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<DiagramPosition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
}

/// `LAYER_COLORS` (`types/diagram.ts:89`).
pub const LAYER_COLORS: [&str; 8] =
    ["#3b82f6", "#10b981", "#f59e0b", "#ef4444", "#8b5cf6", "#ec4899", "#06b6d4", "#84cc16"];

/// `diagramTableId` (`ED:122-125`): `schema.name` only for a multi-schema diagram and a non-empty schema.
pub fn diagram_table_id(name: &str, schema: Option<&str>, multi_schema: bool) -> String {
    match schema {
        Some(schema) if multi_schema && !schema.is_empty() => format!("{schema}.{name}"),
        _ => name.to_string(),
    }
}

/// `relationshipId` (`ED:126-128`); `targetId || fk.ref_table`.
fn relationship_id(source_id: &str, fk: &ForeignKeyInfo, target_id: &str) -> String {
    let name = if fk.name.is_empty() { "foreign_key" } else { fk.name.as_str() };
    let target = if target_id.is_empty() { fk.ref_table.as_str() } else { target_id };
    [source_id, name, fk.column.as_str(), target, fk.ref_column.as_str()].join(":")
}

fn column_exists(table: &DiagramTable, column: &str) -> bool {
    table.columns.iter().any(|candidate| candidate.name == column)
}

/// `sourceColumnsContainUniqueKey` (`ED:135-139`): every key column is among the FK columns.
fn contains_key(source_columns: &[&str], key_columns: &[&str]) -> bool {
    !key_columns.is_empty() && key_columns.iter().all(|column| source_columns.contains(column))
}

/// `foreignKeySourceColumns` (`ED:141-144`).
fn foreign_key_source_columns<'a>(table: &'a DiagramTable, fk: &'a ForeignKeyInfo) -> Vec<&'a str> {
    if fk.name.is_empty() {
        return vec![fk.column.as_str()];
    }
    table
        .foreign_keys
        .iter()
        .filter(|candidate| candidate.name == fk.name && candidate.ref_table == fk.ref_table)
        .map(|candidate| candidate.column.as_str())
        .collect()
}

/// `foreignKeySourceCardinality` (`ED:159-171`).
pub fn foreign_key_source_cardinality(table: &DiagramTable, fk: &ForeignKeyInfo) -> Cardinality {
    let source_columns = foreign_key_source_columns(table, fk);
    let primary_key: Vec<&str> =
        table.columns.iter().filter(|column| column.is_primary_key).map(|column| column.name.as_str()).collect();
    if contains_key(&source_columns, &primary_key) {
        return Cardinality::One;
    }
    if let [only] = source_columns.as_slice() {
        if table.columns.iter().find(|column| column.name == *only).is_some_and(|column| column.is_unique) {
            return Cardinality::One;
        }
    }
    let has_unique_index = table.indexes.iter().any(|index| {
        let columns: Vec<&str> = index.columns.iter().map(String::as_str).collect();
        (index.is_unique || index.is_primary)
            && index.filter.as_deref().unwrap_or("").trim().is_empty()
            && contains_key(&source_columns, &columns)
    });
    if has_unique_index {
        Cardinality::One
    } else {
        Cardinality::Many
    }
}

/// `buildDiagramRelationships` (`ED:184-246`).
pub fn build_diagram_relationships(
    tables: &[DiagramTable],
    custom: &[CustomRelationship],
    multi_schema: bool,
) -> Vec<DiagramRelationship> {
    // `new Map(...)`: a later table with the same id wins; the other two keep the first.
    let mut by_id: HashMap<String, &DiagramTable> = HashMap::new();
    let mut by_schema_and_name: HashMap<(&str, &str), &DiagramTable> = HashMap::new();
    let mut by_name: HashMap<&str, &DiagramTable> = HashMap::new();
    for table in tables {
        by_id.insert(table.id(multi_schema), table);
        by_schema_and_name.entry((table.schema_str(), table.name.as_str())).or_insert(table);
        by_name.entry(table.name.as_str()).or_insert(table);
    }

    let mut out = Vec::new();
    for table in tables {
        let source_id = table.id(multi_schema);
        for fk in &table.foreign_keys {
            let target = match fk.ref_schema.as_deref().filter(|schema| !schema.is_empty()) {
                // A named `ref_schema` only matches inside that schema.
                Some(schema) => by_schema_and_name.get(&(schema, fk.ref_table.as_str())).copied(),
                // The source's own schema, never another one in multi-schema mode.
                None if !table.schema_str().is_empty() => {
                    by_schema_and_name.get(&(table.schema_str(), fk.ref_table.as_str())).copied()
                }
                // Single-schema mode, no qualification: the bare name.
                None if !multi_schema => by_name.get(fk.ref_table.as_str()).copied(),
                None => None,
            };
            let Some(target) = target else { continue };
            let target_id = target.id(multi_schema);
            out.push(DiagramRelationship {
                id: relationship_id(&source_id, fk, &target_id),
                name: fk.name.clone(),
                kind: RelationshipKind::ForeignKey,
                source_table: source_id.clone(),
                source_column: fk.column.clone(),
                target_table: target_id,
                target_column: fk.ref_column.clone(),
                source_cardinality: foreign_key_source_cardinality(table, fk),
                target_cardinality: Cardinality::One,
            });
        }
    }

    // A custom relationship names its tables by canvas id or bare name, and needs both columns.
    let find = |name: &str| by_id.get(name).copied().or_else(|| tables.iter().find(|table| table.name == name));
    for relationship in custom {
        let (Some(source), Some(target)) = (find(&relationship.source_table), find(&relationship.target_table)) else {
            continue;
        };
        if !column_exists(source, &relationship.source_column) || !column_exists(target, &relationship.target_column) {
            continue;
        }
        out.push(DiagramRelationship {
            id: relationship.id.clone(),
            name: relationship.name.clone(),
            kind: RelationshipKind::Custom,
            source_table: source.id(multi_schema),
            source_column: relationship.source_column.clone(),
            target_table: target.id(multi_schema),
            target_column: relationship.target_column.clone(),
            source_cardinality: relationship.source_cardinality,
            target_cardinality: relationship.target_cardinality,
        });
    }
    deduplicate_relationships(out)
}

/// `deduplicateRelationships` (`ED:248-261`): the first of each `source:sourceColumn:target:targetColumn`.
pub fn deduplicate_relationships(rels: Vec<DiagramRelationship>) -> Vec<DiagramRelationship> {
    let mut seen = HashSet::new();
    rels.into_iter()
        .filter(|rel| {
            seen.insert(format!(
                "{}:{}:{}:{}",
                rel.source_table, rel.source_column, rel.target_table, rel.target_column
            ))
        })
        .collect()
}

/// `InferredRelationshipInput` (`ED:263-271`) without the confidence and strategy (P4.6 reads them).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InferredInput {
    pub id: String,
    pub source_table: String,
    pub source_column: String,
    pub target_table: String,
    pub target_column: String,
}

/// `toDiagramRelationship` (`ED:273-285`).
fn to_diagram_relationship(input: &InferredInput) -> DiagramRelationship {
    DiagramRelationship {
        id: input.id.clone(),
        name: format!("{}_{}_{}_{}", input.source_table, input.source_column, input.target_table, input.target_column),
        kind: RelationshipKind::Inferred,
        source_table: input.source_table.clone(),
        source_column: input.source_column.clone(),
        target_table: input.target_table.clone(),
        target_column: input.target_column.clone(),
        source_cardinality: Cardinality::Many,
        target_cardinality: Cardinality::One,
    }
}

/// `mergeRelationshipsWithInferred` (`ED:287-299`). P4.6 plugs the auto-match engine in here.
pub fn merge_relationships_with_inferred(
    existing: Vec<DiagramRelationship>,
    inferred: &[InferredInput],
) -> Vec<DiagramRelationship> {
    let mut ids: HashSet<String> = existing.iter().map(|rel| rel.id.clone()).collect();
    let mut merged = existing;
    for input in inferred {
        if ids.insert(input.id.clone()) {
            merged.push(to_diagram_relationship(input));
        }
    }
    deduplicate_relationships(merged)
}

/// `filterDiagramTables` (`ED:301-312`): a blank query keeps every table.
pub fn filter_diagram_tables<'a>(tables: &'a [DiagramTable], query: &str) -> Vec<&'a DiagramTable> {
    let q = js_trim(query).to_lowercase();
    if q.is_empty() {
        return tables.iter().collect();
    }
    let has = |text: &str| text.to_lowercase().contains(&q);
    tables
        .iter()
        .filter(|table| {
            let schema = table.schema_str();
            (!schema.is_empty() && has(schema))
                || has(&table.name)
                || (!schema.is_empty() && has(&format!("{schema}.{}", table.name)))
                || table.columns.iter().any(|column| has(&column.name) || has(&column.data_type))
                || table.foreign_keys.iter().any(|fk| {
                    has(&fk.name)
                        || has(&fk.column)
                        || has(&fk.ref_table)
                        || has(&fk.ref_column)
                        || fk.ref_schema.as_deref().is_some_and(|schema| !schema.is_empty() && has(schema))
                })
        })
        .collect()
}

/// `String.prototype.trim`: WhiteSpace and LineTerminator (not `char::is_whitespace`: U+FEFF is trimmed
/// by JS and U+0085 is not).
fn js_trim(text: &str) -> &str {
    text.trim_matches(|ch: char| {
        matches!(
            ch,
            '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
                ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
        )
    })
}

/// `DiagramLayoutOptions` (`ED:112-120`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GridOptions {
    pub columns_per_row: Option<usize>,
    pub card_width: Option<f64>,
    pub gap_x: Option<f64>,
    pub gap_y: Option<f64>,
    pub margin: Option<f64>,
    pub row_height: Option<f64>,
}

/// `layoutDiagramTables` (`ED:314-347`). `tables` are `(name, schema, column count)`. A multi-schema table
/// is stored under its bare name and under `schema.name` (the later of two same-named tables wins the
/// bare name, as in Vue).
pub fn layout_diagram_tables(
    tables: &[(String, Option<String>, usize)],
    opts: &GridOptions,
    multi_schema: bool,
) -> BTreeMap<String, DiagramPosition> {
    let columns_per_row =
        opts.columns_per_row.unwrap_or_else(|| (tables.len().max(1) as f64).sqrt().ceil() as usize).max(1);
    let card_width = opts.card_width.unwrap_or(260.0);
    let gap_x = opts.gap_x.unwrap_or(56.0);
    let gap_y = opts.gap_y.unwrap_or(40.0);
    let margin = opts.margin.unwrap_or(40.0);
    let measure = |columns: usize| opts.row_height.unwrap_or(44.0 + columns as f64 * 24.0 + 12.0);

    let mut positions = BTreeMap::new();
    let mut y = margin;
    for row in tables.chunks(columns_per_row) {
        let content_height = row.iter().map(|(_, _, columns)| measure(*columns)).fold(f64::NEG_INFINITY, f64::max);
        for (col, (name, schema, _)) in row.iter().enumerate() {
            let pos = DiagramPosition { x: margin + col as f64 * (card_width + gap_x), y };
            positions.insert(name.clone(), pos);
            if let Some(schema) = schema.as_deref().filter(|schema| multi_schema && !schema.is_empty()) {
                positions.insert(format!("{schema}.{name}"), pos);
            }
        }
        y += content_height + gap_y;
    }
    positions
}

/// `quoteIdentifier` (`ED:349-352`): `^[A-Za-z_][A-Za-z0-9_$]*$` stays bare.
fn quote_identifier(value: &str) -> String {
    let mut chars = value.chars();
    let bare = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if bare {
        value.to_string()
    } else {
        format!("\"{}\"", value.replace('"', "\"\""))
    }
}

/// `DiagramJoinSqlOptions` (`ED:102-105`): `left_join` is Vue's default `LEFT JOIN`, `false` is `INNER JOIN`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinSqlOptions {
    pub left_join: bool,
    pub root_table: Option<String>,
}

impl Default for JoinSqlOptions {
    fn default() -> Self {
        JoinSqlOptions { left_join: true, root_table: None }
    }
}

fn relationship_condition(rel: &DiagramRelationship, aliases: &HashMap<String, String>) -> String {
    let side = |table: &str| aliases.get(table).cloned().unwrap_or_else(|| quote_identifier(table));
    format!(
        "{}.{} = {}.{}",
        side(&rel.source_table),
        quote_identifier(&rel.source_column),
        side(&rel.target_table),
        quote_identifier(&rel.target_column)
    )
}

/// `buildDiagramJoinSql` (`ED:370-406`).
pub fn build_diagram_join_sql(rels: &[DiagramRelationship], opts: &JoinSqlOptions) -> String {
    let joinable: Vec<&DiagramRelationship> = rels
        .iter()
        .filter(|rel| {
            !rel.source_table.is_empty()
                && !rel.source_column.is_empty()
                && !rel.target_table.is_empty()
                && !rel.target_column.is_empty()
        })
        .collect();
    if joinable.is_empty() {
        return String::new();
    }

    let join_type = if opts.left_join { "LEFT JOIN" } else { "INNER JOIN" };
    let root = opts
        .root_table
        .as_deref()
        .filter(|root| {
            !root.is_empty() && joinable.iter().any(|rel| rel.source_table == *root || rel.target_table == *root)
        })
        .unwrap_or(joinable[0].source_table.as_str())
        .to_string();
    // `joinedTables` is an insertion-ordered Set, `aliases` a Map keyed the same way.
    let mut joined: Vec<String> = vec![root.clone()];
    let mut aliases: HashMap<String, String> = HashMap::from([(root.clone(), "t1".to_string())]);
    let mut consumed: HashSet<&str> = HashSet::new();
    let mut join_lines: Vec<String> = Vec::new();

    while consumed.len() < joinable.len() {
        // `nextJoinableRelationship`: the first unconsumed relationship with exactly one joined end.
        let Some(next) = joinable.iter().find(|rel| {
            if consumed.contains(rel.id.as_str()) {
                return false;
            }
            joined.contains(&rel.source_table) != joined.contains(&rel.target_table)
        }) else {
            break;
        };
        let source_joined = joined.contains(&next.source_table);
        let target_joined = joined.contains(&next.target_table);
        let table_to_join = if source_joined && !target_joined { &next.target_table } else { &next.source_table };
        if !joined.contains(table_to_join) {
            let previous = joined.clone();
            aliases.insert(table_to_join.clone(), format!("t{}", aliases.len() + 1));
            joined.push(table_to_join.clone());
            let conditions: Vec<&&DiagramRelationship> = joinable
                .iter()
                .filter(|item| {
                    !consumed.contains(item.id.as_str())
                        && ((item.source_table == *table_to_join && previous.contains(&item.target_table))
                            || (item.target_table == *table_to_join && previous.contains(&item.source_table)))
                })
                .collect();
            for item in &conditions {
                consumed.insert(item.id.as_str());
            }
            join_lines.push(format!(
                "{join_type} {} {} ON {}",
                quote_identifier(table_to_join),
                aliases[table_to_join],
                conditions.iter().map(|item| relationship_condition(item, &aliases)).collect::<Vec<_>>().join(" AND ")
            ));
        }
        consumed.insert(next.id.as_str());
    }

    let where_rels: Vec<&&DiagramRelationship> = joinable
        .iter()
        .filter(|rel| {
            !consumed.contains(rel.id.as_str())
                && joined.contains(&rel.source_table)
                && joined.contains(&rel.target_table)
        })
        .collect();
    for rel in &where_rels {
        consumed.insert(rel.id.as_str());
    }
    let where_line = if where_rels.is_empty() {
        String::new()
    } else {
        format!(
            "WHERE {}",
            where_rels.iter().map(|rel| relationship_condition(rel, &aliases)).collect::<Vec<_>>().join(" AND ")
        )
    };
    let select_list = joined.iter().map(|table| format!("  {}.*", aliases[table])).collect::<Vec<_>>().join(",\n");
    let notes: Vec<String> = joinable
        .iter()
        .filter(|rel| !consumed.contains(rel.id.as_str()))
        .map(|rel| {
            format!(
                "-- Disconnected relationship skipped: {}.{} = {}.{}",
                rel.source_table, rel.source_column, rel.target_table, rel.target_column
            )
        })
        .collect();

    let mut lines =
        vec!["SELECT".to_string(), select_list, format!("FROM {} {}", quote_identifier(&root), aliases[&root])];
    lines.extend(join_lines);
    lines.push(where_line);
    lines.extend(notes);
    lines.into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n")
}

// ---- localeCompare ---------------------------------------------------------------------------

/// ASCII punctuation, whitespace first, in ICU root order (R7).
const PUNCTUATION_ORDER: &str = "\t\n\u{0B}\u{0C}\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

/// `(primary weight, tertiary weight)` of one character; `None` for the completely ignorable controls.
fn collation_key(ch: char) -> Option<(u32, u8)> {
    match ch {
        '\0'..='\u{08}' | '\u{0E}'..='\u{1F}' | '\u{7F}' => None,
        '0'..='9' => Some((100 + ch as u32 - '0' as u32, 0)),
        'a'..='z' => Some((200 + ch as u32 - 'a' as u32, 0)),
        'A'..='Z' => Some((200 + ch as u32 - 'A' as u32, 1)),
        _ if ch.is_ascii() => PUNCTUATION_ORDER.chars().position(|p| p == ch).map(|i| (1 + i as u32, 0)),
        // Non-ASCII falls back to code-point order, after every ASCII letter (a gap row).
        _ => Some((1000 + ch as u32, 0)),
    }
}

/// `a.localeCompare(b)` for ASCII under the ICU root collation: punctuation, then digits, then letters
/// case-insensitively; on a tie the lowercase form sorts first. Digits compare one by one (`a10 < a2`).
/// Non-ASCII compares by code point.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    let keys = |text: &str| text.chars().filter_map(collation_key).collect::<Vec<_>>();
    let (ka, kb) = (keys(a), keys(b));
    ka.iter()
        .map(|key| key.0)
        .cmp(kb.iter().map(|key| key.0))
        .then_with(|| ka.iter().map(|key| key.1).cmp(kb.iter().map(|key| key.1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_compare_orders_case_and_punctuation() {
        assert_eq!(locale_compare("a", "A"), Ordering::Less);
        assert_eq!(locale_compare("A", "b"), Ordering::Less);
        assert_eq!(locale_compare("_x", "a"), Ordering::Less);
        assert_eq!(locale_compare("9", "a"), Ordering::Less);
        assert_eq!(locale_compare("a10", "a2"), Ordering::Less);
        assert_eq!(locale_compare("", "a"), Ordering::Less);
        assert_eq!(locale_compare("ab", "aB"), Ordering::Less);
        assert_eq!(locale_compare("a\u{1}b", "ab"), Ordering::Equal);
    }

    #[test]
    fn quote_identifier_keeps_plain_names() {
        assert_eq!(quote_identifier("users"), "users");
        assert_eq!(quote_identifier("a$1"), "a$1");
        assert_eq!(quote_identifier("1a"), "\"1a\"");
        assert_eq!(quote_identifier("we\"ird"), "\"we\"\"ird\"");
        assert_eq!(quote_identifier(""), "\"\"");
    }

    #[test]
    fn default_grid_uses_ceil_sqrt_columns() {
        let tables: Vec<_> = (0..7).map(|i| (format!("t{i}"), None, 1)).collect();
        let positions = layout_diagram_tables(&tables, &GridOptions::default(), false);
        assert_eq!(positions["t2"], DiagramPosition { x: 40.0 + 2.0 * 316.0, y: 40.0 });
        assert_eq!(positions["t3"].x, 40.0);
        assert!(positions["t3"].y > 40.0);
    }
}
