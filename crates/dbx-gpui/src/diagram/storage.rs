//! The diagram's persisted rows: positions and layers (read and written), custom relationships and
//! the match confirms and ignores (read only: P4.5 never writes them, R2).
//!
//! The rows are `ui:dbx:diagram:<kind>:v1:<connectionId>:<database>:<schemaKey>`, the exact Vue
//! `localStorage` keys the importer carried over (`settings/registry.rs`, prefix `dbx:diagram:`).
//! Like `grid::layout_store` they are not preloaded: a row is read on first use on
//! `services::runtime()` (`layout_store::load_row`) and written with `SettingsStore::set_raw`.
//! Mirrors `lib/diagram/draft-storage.ts` (`DS:`), `match-storage.ts` (`MS:`) and
//! `SchemaDiagramDialog.vue` (`SDD:`).

use std::collections::{BTreeMap, HashMap};

use gpui_kit::{App, BorrowAppContext as _, Task};
use serde_json::Value;

use crate::grid::layout_store::load_row_tagged;

/// `load_row` for a diagram row: failure lines say `diagram` and the row kind, never the scope names.
fn load_row(key: String, cx: &mut App) -> Task<Value> {
    load_row_tagged(key, "diagram", cx)
}
use crate::settings::SettingsStore;

use super::model::{CustomRelationship, DiagramLayer, DiagramPosition, DiagramTable, LayerLayoutMode};

/// The `(connectionId, database, schemaKey)` a diagram's rows are scoped to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagramScope {
    pub connection_id: String,
    pub database: String,
    pub schema_key: String,
}

impl DiagramScope {
    /// Vue skips every read and write without a connection or a database (`DS:34`, `:59`).
    pub fn is_usable(&self) -> bool {
        !self.connection_id.is_empty() && !self.database.is_empty()
    }
}

/// Which match list to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchKind {
    Confirms,
    Ignores,
}

impl MatchKind {
    fn row_kind(self) -> &'static str {
        match self {
            MatchKind::Confirms => "match-confirms",
            MatchKind::Ignores => "match-ignores",
        }
    }
}

/// `storageKey` (`DS:14-16`): no encoding, so a connection id holding `:` is as ambiguous as in Vue.
pub fn storage_key(kind: &str, scope: &DiagramScope) -> String {
    ["dbx", "diagram", kind, "v1", &scope.connection_id, &scope.database, &scope.schema_key].join(":")
}

/// `effectiveSchemaKey` (`SDD:406-414`). `all_schemas` is the loaded schema list; "all selected" needs it non-empty.
pub fn effective_schema_key(
    schema_aware: bool,
    database: &str,
    schema: &str,
    selected: &[String],
    all_schemas: &[String],
) -> String {
    // Non-schema-aware drivers persisted with the database name in this slot.
    if !schema_aware {
        return database.to_string();
    }
    if !all_schemas.is_empty() && all_schemas.iter().all(|schema| selected.contains(schema)) {
        return "__all__".to_string();
    }
    match selected {
        [] => schema.to_string(),
        [only] => only.clone(),
        _ => {
            // `Array.prototype.sort()` compares UTF-16 code units.
            let mut sorted = selected.to_vec();
            sorted.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            sorted.join(",")
        }
    }
}

/// `sanitizePositions` (`DS:29-41`): a plain object whose entries are non-empty names mapped to an object
/// with finite numeric `x` and `y`.
pub fn sanitize_positions(raw: &Value) -> BTreeMap<String, DiagramPosition> {
    let Some(object) = raw.as_object() else { return BTreeMap::new() };
    let finite = |value: Option<&Value>| match value {
        Some(Value::Number(number)) => number.as_f64().filter(|n| n.is_finite()),
        _ => None,
    };
    object
        .iter()
        .filter(|(name, _)| !name.is_empty())
        .filter_map(|(name, value)| {
            let entry = value.as_object()?;
            Some((name.clone(), DiagramPosition { x: finite(entry.get("x"))?, y: finite(entry.get("y"))? }))
        })
        .collect()
}

/// `hasUsablePersistedPositions` (`DS:97-103`).
pub fn has_usable_persisted_positions(saved: &BTreeMap<String, DiagramPosition>, names: &[String]) -> bool {
    names.iter().any(|name| saved.get(name).is_some_and(|pos| pos.x.is_finite() && pos.y.is_finite()))
}

/// `loadPersistedPositions`.
pub fn load_positions(scope: &DiagramScope, cx: &mut App) -> Task<BTreeMap<String, DiagramPosition>> {
    if !scope.is_usable() {
        return Task::ready(BTreeMap::new());
    }
    let row = load_row(storage_key("positions", scope), cx);
    cx.spawn(async move |_| sanitize_positions(&row.await))
}

/// A layers row as typed layers; a row that is not an array is `[]` (`parseJson` fallback). Vue's
/// `loadPersistedLayers` (`DS:72-76`) is a bare `JSON.parse` and `loadLayers` spreads each entry, so one
/// odd entry never costs the others: each entry is read on its own and leniently (a `null` or missing
/// optional field takes Vue's fallback, a non-finite position or size is treated as missing). Only an
/// entry that is not an object or has no string `id` is dropped.
pub fn parse_layers(raw: &Value) -> Vec<DiagramLayer> {
    raw.as_array().map(|items| items.iter().filter_map(parse_layer).collect()).unwrap_or_default()
}

fn parse_layer(item: &Value) -> Option<DiagramLayer> {
    let entry = item.as_object()?;
    let text = |key: &str, fallback: &str| entry.get(key).and_then(Value::as_str).unwrap_or(fallback).to_string();
    let flag = |key: &str, fallback: bool| entry.get(key).and_then(Value::as_bool).unwrap_or(fallback);
    let number = |value: Option<&Value>| value.and_then(Value::as_f64).filter(|n| n.is_finite());
    let position = entry
        .get("position")
        .and_then(Value::as_object)
        .and_then(|position| Some(DiagramPosition { x: number(position.get("x"))?, y: number(position.get("y"))? }));
    Some(DiagramLayer {
        id: entry.get("id").and_then(Value::as_str)?.to_string(),
        name: text("name", ""),
        color: text("color", "#9ca3af"),
        table_names: entry
            .get("tableNames")
            .and_then(Value::as_array)
            .map(|names| names.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default(),
        collapsed: flag("collapsed", false),
        visible: flag("visible", true),
        layout_mode: if entry.get("layoutMode").and_then(Value::as_str) == Some("free") {
            LayerLayoutMode::Free
        } else {
            LayerLayoutMode::Auto
        },
        position,
        width: number(entry.get("width")),
        height: number(entry.get("height")),
    })
}

/// `loadPersistedLayers` (`DS:72-76`), with `layerStore.loadLayers`'s `layoutMode ?? "auto"`.
pub fn load_layers(scope: &DiagramScope, cx: &mut App) -> Task<Vec<DiagramLayer>> {
    if !scope.is_usable() {
        return Task::ready(Vec::new());
    }
    let row = load_row(storage_key("layers", scope), cx);
    cx.spawn(async move |_| parse_layers(&row.await))
}

/// `loadCustomRelationships` (`SDD:959-971`): entries that pass `isStoredRelationship` (`SDD:945-957`), in order.
pub fn parse_custom_relationships(raw: &Value) -> Vec<CustomRelationship> {
    raw.as_array()
        .map(|items| items.iter().filter_map(|item| serde_json::from_value(item.clone()).ok()).collect())
        .unwrap_or_default()
}

/// `loadCustomRelationships`. Read only in P4.5; `relationships` rows are written by P4.6.
pub fn load_custom_relationships(scope: &DiagramScope, cx: &mut App) -> Task<Vec<CustomRelationship>> {
    if !scope.is_usable() {
        return Task::ready(Vec::new());
    }
    let row = load_row(storage_key("relationships", scope), cx);
    cx.spawn(async move |_| parse_custom_relationships(&row.await))
}

/// `loadMatchConfirms` / `loadMatchIgnores` (`MS:8-21`): a non-array is `[]`. Read only.
pub fn load_match_ids(kind: MatchKind, scope: &DiagramScope, cx: &mut App) -> Task<Vec<String>> {
    if !scope.is_usable() {
        return Task::ready(Vec::new());
    }
    let row = load_row(storage_key(kind.row_kind(), scope), cx);
    cx.spawn(async move |_| {
        row.await
            .as_array()
            .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default()
    })
}

fn save_row(key: String, value: Value, cx: &mut App) {
    if !cx.has_global::<SettingsStore>() {
        return;
    }
    if let Err(error) = cx.update_global::<SettingsStore, _>(|store, _| store.set_raw(&key, value)) {
        eprintln!("DBX_GPUI diagram:save {}: {error}", key.split(':').nth(2).unwrap_or("?"));
    }
}

/// `savePersistedPositions` (`DS:82-87`): the sanitised map, written as a JSON object.
pub fn save_positions(scope: &DiagramScope, positions: &BTreeMap<String, DiagramPosition>, cx: &mut App) {
    if !scope.is_usable() {
        return;
    }
    let clean: BTreeMap<&String, &DiagramPosition> =
        positions.iter().filter(|(name, pos)| !name.is_empty() && pos.x.is_finite() && pos.y.is_finite()).collect();
    match serde_json::to_value(clean) {
        Ok(value) => save_row(storage_key("positions", scope), value, cx),
        Err(error) => eprintln!("DBX_GPUI diagram:save positions: {error}"),
    }
}

/// `savePersistedLayers` (`DS:71-75`).
pub fn save_layers(scope: &DiagramScope, layers: &[DiagramLayer], cx: &mut App) {
    if !scope.is_usable() {
        return;
    }
    match serde_json::to_value(layers) {
        Ok(value) => save_row(storage_key("layers", scope), value, cx),
        Err(error) => eprintln!("DBX_GPUI diagram:save layers: {error}"),
    }
}

/// The multi-schema layer-name rewrite of `loadDiagram` (`SDD:1434-1449`): a bare name that is unique
/// among the tables and has a schema becomes `schema.name`; an ambiguous or unknown name stays.
pub fn rewrite_layer_table_names_for_multi_schema(layers: &mut [DiagramLayer], tables: &[DiagramTable]) {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for table in tables {
        *counts.entry(table.name.as_str()).or_default() += 1;
    }
    for layer in layers {
        for name in &mut layer.table_names {
            if name.contains('.') {
                continue;
            }
            let Some(table) = tables.iter().find(|table| table.name == *name) else { continue };
            if counts.get(name.as_str()) == Some(&1) {
                if let Some(schema) = table.schema.as_deref().filter(|schema| !schema.is_empty()) {
                    *name = format!("{schema}.{}", table.name);
                }
            }
        }
    }
}
