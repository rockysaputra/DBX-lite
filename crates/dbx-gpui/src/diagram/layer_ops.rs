//! layer_ops: P4.5 Task 6 (the layer operations). Pure: the Pinia layer store (`lib/diagram/layer-store.ts`,
//! "LS") and the table lists of `LayerPanel.vue` ("LP") over a plain `Vec<DiagramLayer>`.

use std::sync::OnceLock;

use regex::Regex;

use super::model::{DiagramLayer, DiagramPosition, DiagramTable, LayerLayoutMode, LAYER_COLORS};

/// `getLayerColor` fallback (`LS:47-49`).
pub const DEFAULT_LAYER_COLOR: &str = "#9ca3af";
/// `newName.length > 50` (`LP:244`).
pub const MAX_LAYER_NAME_LEN: usize = 50;

/// Why `handleRenameLayer` (`LP:208`) did not rename.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenameError {
    /// A blank name (or a missing layer): the edit is cancelled without a toast.
    Empty,
    /// More than 50 UTF-16 units: `diagram.layerNameTooLong`.
    TooLong,
    /// Fails `^[\p{L}\p{N}][\p{L}\p{N}_\-.\s]*$`: `diagram.layerNameInvalid`.
    Invalid,
    /// Another layer has the name: `diagram.layerNameExists`.
    Exists,
    /// The same name as before: the edit is cancelled without a toast.
    Unchanged,
}

impl RenameError {
    /// The toast key (3000 ms in Vue), `None` when the edit just cancels.
    pub fn toast_key(self) -> Option<&'static str> {
        match self {
            RenameError::TooLong => Some("diagram.layerNameTooLong"),
            RenameError::Invalid => Some("diagram.layerNameInvalid"),
            RenameError::Exists => Some("diagram.layerNameExists"),
            RenameError::Empty | RenameError::Unchanged => None,
        }
    }
}

/// `generateLayerId` (`LS:6-8`): `layer-{now}-{random base36}`.
fn layer_id(now_ms: u64, rand: u32) -> String {
    format!("layer-{now_ms}-{}", base36(u64::from(rand)))
}

fn base36(mut n: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".into();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// `getNextColor` (`LS:10-18`): the first palette colour no layer uses, else `colors[existing % 8]`.
fn next_color(layers: &[DiagramLayer]) -> String {
    LAYER_COLORS
        .iter()
        .find(|color| !layers.iter().any(|layer| layer.color == **color))
        .copied()
        .unwrap_or(LAYER_COLORS[layers.len() % LAYER_COLORS.len()])
        .to_string()
}

/// `getNextLayerName` (`LS:20-31`): `Layer {max N + 1}` over the names that read `Layer N`.
fn next_name(layers: &[DiagramLayer]) -> String {
    let max = layers
        .iter()
        .filter_map(|layer| layer.name.strip_prefix("Layer "))
        .filter(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
        .filter_map(|rest| rest.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    format!("Layer {}", max + 1)
}

/// `addLayer` (`LS:50`): every other layer collapses; the new one is expanded, visible, `auto`.
pub fn add_layer(
    layers: &mut Vec<DiagramLayer>,
    name: Option<String>,
    position: DiagramPosition,
    size: (f64, f64),
    now_ms: u64,
    rand: u32,
) -> &DiagramLayer {
    for layer in layers.iter_mut() {
        layer.collapsed = true;
    }
    let name = name.filter(|name| !name.is_empty()).unwrap_or_else(|| next_name(layers));
    let layer = DiagramLayer {
        id: layer_id(now_ms, rand),
        name,
        color: next_color(layers),
        table_names: Vec::new(),
        collapsed: false,
        visible: true,
        layout_mode: LayerLayoutMode::Auto,
        position: Some(position),
        width: Some(size.0),
        height: Some(size.1),
    };
    layers.push(layer);
    layers.last().expect("a layer was just pushed")
}

/// `removeLayer` (`LS:86`).
pub fn remove_layer(layers: &mut Vec<DiagramLayer>, id: &str) {
    if let Some(index) = layers.iter().position(|layer| layer.id == id) {
        layers.remove(index);
    }
}

fn name_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"^[\p{L}\p{N}][\p{L}\p{N}_\-.\s]*$").expect("layer name pattern"))
}

/// `handleRenameLayer` (`LP:208`) with `renameLayer` (`LS:105-110`): trims, then the checks in Vue's
/// order (blank, length, characters, another layer's name, the same name).
pub fn rename_layer(layers: &mut [DiagramLayer], id: &str, new_name: &str) -> Result<(), RenameError> {
    let Some(index) = layers.iter().position(|layer| layer.id == id) else { return Err(RenameError::Empty) };
    let name = new_name.trim();
    if name.is_empty() {
        return Err(RenameError::Empty);
    }
    if name.encode_utf16().count() > MAX_LAYER_NAME_LEN {
        return Err(RenameError::TooLong);
    }
    if !name_pattern().is_match(name) {
        return Err(RenameError::Invalid);
    }
    if layers.iter().any(|layer| layer.id != id && layer.name == name) {
        return Err(RenameError::Exists);
    }
    if layers[index].name == name {
        return Err(RenameError::Unchanged);
    }
    layers[index].name = name.to_string();
    Ok(())
}

fn layer_mut<'a>(layers: &'a mut [DiagramLayer], id: &str) -> Option<&'a mut DiagramLayer> {
    layers.iter_mut().find(|layer| layer.id == id)
}

/// `addTableToLayer` (`LS:112-117`): no duplicates.
fn push_table(layers: &mut [DiagramLayer], layer_id: &str, name: &str) {
    if let Some(layer) = layer_mut(layers, layer_id) {
        if !layer.table_names.iter().any(|existing| existing == name) {
            layer.table_names.push(name.to_string());
        }
    }
}

/// `removeTableFromLayer` (`LS:119-124`).
pub fn remove_table_from_layer(layers: &mut [DiagramLayer], layer_id: &str, table_name: &str) {
    if let Some(layer) = layer_mut(layers, layer_id) {
        layer.table_names.retain(|name| name != table_name);
    }
}

/// `moveTableToLayer` (`LS:126-132`): leaves the first layer that holds the name, joins the target.
pub fn move_table_to_layer(layers: &mut [DiagramLayer], table_name: &str, target_layer_id: &str) {
    let current = layers
        .iter()
        .find(|layer| layer.table_names.iter().any(|name| name == table_name))
        .map(|layer| layer.id.clone());
    if let Some(current) = current.filter(|id| id != target_layer_id) {
        remove_table_from_layer(layers, &current, table_name);
    }
    push_table(layers, target_layer_id, table_name);
}

/// `setLayoutMode` (`LS:82-87`).
pub fn set_layout_mode(layers: &mut [DiagramLayer], id: &str, mode: LayerLayoutMode) {
    if let Some(layer) = layer_mut(layers, id) {
        layer.layout_mode = mode;
    }
}

/// `toggleLayerVisibility` (`LS:130`).
pub fn toggle_visibility(layers: &mut [DiagramLayer], id: &str) {
    if let Some(layer) = layer_mut(layers, id) {
        layer.visible = !layer.visible;
    }
}

/// `toggleLayerCollapse` (`LS:141-146`).
pub fn toggle_collapse(layers: &mut [DiagramLayer], id: &str) {
    if let Some(layer) = layer_mut(layers, id) {
        layer.collapsed = !layer.collapsed;
    }
}

/// `handleAddSelectedTables` (`LP:162-181`): every selected id (a table id or a bare name) leaves every layer
/// that holds its key or its bare name, then joins `layer_id` under its key.
pub fn add_tables_to_layer(
    layers: &mut [DiagramLayer],
    layer_id: &str,
    table_ids: &[String],
    tables: &[DiagramTable],
    multi_schema: bool,
) {
    for table_id in table_ids {
        let table = tables.iter().find(|table| table.id(multi_schema) == *table_id || table.name == *table_id);
        let key = table.map_or_else(|| table_id.clone(), |table| table.id(multi_schema));
        let raw = table.map(|table| table.name.as_str());
        for layer in layers.iter_mut() {
            layer.table_names.retain(|name| *name != key);
            if let Some(raw) = raw {
                layer.table_names.retain(|name| name != raw);
            }
        }
        push_table(layers, layer_id, &key);
    }
}

/// `handleRemoveTable` (`LP:292-301`): the given name, the table's key and its bare name leave the layer.
pub fn remove_table_everywhere_in_layer(
    layers: &mut [DiagramLayer],
    layer_id: &str,
    table_name: &str,
    tables: &[DiagramTable],
    multi_schema: bool,
) {
    remove_table_from_layer(layers, layer_id, table_name);
    if let Some(table) = tables.iter().find(|table| table.name == table_name || table.id(multi_schema) == table_name) {
        remove_table_from_layer(layers, layer_id, &table.id(multi_schema));
        remove_table_from_layer(layers, layer_id, &table.name);
    }
}

/// `getLayerColor` (`LS:42-45`) as the card stripe resolves it: the layer holding the table id, else its bare
/// name; `#9ca3af` for none.
pub fn layer_color_for_table(layers: &[DiagramLayer], table_id: &str, raw_name: &str) -> String {
    layers
        .iter()
        .find(|layer| layer.table_names.iter().any(|name| name == table_id))
        .or_else(|| layers.iter().find(|layer| layer.table_names.iter().any(|name| name == raw_name)))
        .map_or(DEFAULT_LAYER_COLOR, |layer| layer.color.as_str())
        .to_string()
}

// ------------------------------------------------------------------------------------ the panel's lists

/// `findLayerForTable` (`LP:113-116`): the first layer (not `exclude`) that lists the table's key or name.
pub fn find_layer_for_table<'a>(
    layers: &'a [DiagramLayer],
    table: &DiagramTable,
    multi_schema: bool,
    exclude: Option<&str>,
) -> Option<&'a DiagramLayer> {
    let key = table.id(multi_schema);
    layers.iter().find(|layer| {
        exclude != Some(layer.id.as_str()) && layer.table_names.iter().any(|name| *name == key || *name == table.name)
    })
}

/// `availableTables` (`LP:120-122`): the assignable tables that sit in no layer.
pub fn available_tables<'a>(
    layers: &[DiagramLayer],
    tables: &'a [DiagramTable],
    multi_schema: bool,
) -> Vec<&'a DiagramTable> {
    tables.iter().filter(|table| find_layer_for_table(layers, table, multi_schema, None).is_none()).collect()
}

/// `getOtherLayerTables` (`LP:136-138`): the tables that sit in a layer other than `exclude`.
pub fn other_layer_tables<'a>(
    layers: &[DiagramLayer],
    tables: &'a [DiagramTable],
    multi_schema: bool,
    exclude: &str,
) -> Vec<&'a DiagramTable> {
    tables.iter().filter(|table| find_layer_for_table(layers, table, multi_schema, Some(exclude)).is_some()).collect()
}

/// `getLayerTables` (`LP:315-319`): the tables a layer lists, in table order.
pub fn layer_tables<'a>(layer: &DiagramLayer, tables: &'a [DiagramTable], multi_schema: bool) -> Vec<&'a DiagramTable> {
    tables
        .iter()
        .filter(|table| layer.table_names.contains(&table.id(multi_schema)) || layer.table_names.contains(&table.name))
        .collect()
}

/// `matchesAddTableFilter` (`LP:124-128`): a blank filter matches all; else the name, the schema or the key
/// contains it, case-insensitively.
pub fn matches_add_table_filter(table: &DiagramTable, filter: &str, multi_schema: bool) -> bool {
    let query = filter.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    table.name.to_lowercase().contains(&query)
        || table.schema.as_deref().is_some_and(|schema| schema.to_lowercase().contains(&query))
        || table.id(multi_schema).to_lowercase().contains(&query)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(id: &str, name: &str, color: &str) -> DiagramLayer {
        DiagramLayer {
            id: id.into(),
            name: name.into(),
            color: color.into(),
            table_names: Vec::new(),
            collapsed: false,
            visible: true,
            layout_mode: LayerLayoutMode::Auto,
            position: None,
            width: None,
            height: None,
        }
    }

    #[test]
    fn base36_matches_js() {
        assert_eq!(base36(0), "0");
        assert_eq!(base36(35), "z");
        assert_eq!(base36(36), "10");
        assert_eq!(base36(1295), "zz");
    }

    #[test]
    fn next_name_uses_max_plus_one() {
        let layers = vec![layer("a", "Layer 2", "#1"), layer("b", "Layer 7", "#2"), layer("c", "Layer x", "#3")];
        assert_eq!(next_name(&layers), "Layer 8");
        assert_eq!(next_name(&[]), "Layer 1");
    }
}
