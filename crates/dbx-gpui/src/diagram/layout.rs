//! Left-to-right grid layout, layer sizing and placement for the ER diagram (plan P4.5 Task 2). Pure, f64.
//!
//! Mirrors `ltr-auto-layout.ts` (LTR), `size-layer.ts` (SL) and the position helpers of `SchemaDiagramDialog.vue`
//! (SDD:211-218, :232-270, :481-483, :1500-1601). Positions are keyed exactly as Vue keys them: the layout
//! functions use bare table names, the dialog helpers use the table id (`schema.name` in multi-schema mode).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use super::geometry::{
    columns_per_row_for_width, table_card_height, CARD_WIDTH, EMPTY_LAYER_HEIGHT, EMPTY_LAYER_WIDTH, GAP_X, GAP_Y,
    LAYER_CONTENT_PADDING, LAYER_HEADER_HEIGHT, MARGIN,
};
use super::model::{
    layout_diagram_tables, locale_compare, DiagramLayer, DiagramPosition, DiagramTable, GridOptions, LayerLayoutMode,
};

pub type Positions = BTreeMap<String, DiagramPosition>;
pub type Heights = BTreeMap<String, f64>;

/// The height `sizeLayerToFit` and `placeNewLayer` assume for a table without one (SL:54, :21).
const DEFAULT_TABLE_HEIGHT: f64 = 120.;

/// `tableHeightsMap` of `ltr-auto-layout.ts` (LTR:30): bare name -> card height.
fn heights_by_name(tables: &[DiagramTable]) -> Heights {
    tables.iter().map(|t| (t.name.clone(), table_card_height(t.columns.len()))).collect()
}

/// `tableHeightsMap` of the dialog (SDD:123-132): both the bare name and the table id carry the height.
pub fn dialog_table_heights(tables: &[DiagramTable], multi_schema: bool) -> Heights {
    let mut heights = Heights::new();
    for table in tables {
        let h = table_card_height(table.columns.len());
        heights.insert(table.name.clone(), h);
        heights.insert(table.id(multi_schema), h);
    }
    heights
}

fn grid_input(tables: &[&DiagramTable]) -> Vec<(String, Option<String>, usize)> {
    tables.iter().map(|t| (t.name.clone(), t.schema.clone(), t.columns.len())).collect()
}

fn grid_options(columns_per_row: usize, margin: f64) -> GridOptions {
    GridOptions {
        columns_per_row: Some(columns_per_row),
        card_width: Some(CARD_WIDTH),
        gap_x: Some(GAP_X),
        gap_y: Some(GAP_Y),
        margin: Some(margin),
        row_height: None,
    }
}

/// `orderTablesByConnectivity` (LTR:39): connected components stay adjacent, each sorted by `localeCompare`;
/// tables with edges first (in name order), then isolates in name order. Same-named tables behave as in Vue
/// (the component keeps the last one; duplicate isolates are both kept).
pub fn order_tables_by_connectivity(tables: &[DiagramTable], rels: &[(String, String)]) -> Vec<DiagramTable> {
    if tables.len() <= 1 || rels.is_empty() {
        return tables.to_vec();
    }
    let names: BTreeSet<&str> = tables.iter().map(|t| t.name.as_str()).collect();
    let mut adj: BTreeMap<&str, BTreeSet<&str>> = names.iter().map(|n| (*n, BTreeSet::new())).collect();
    for (source, target) in rels {
        if !names.contains(source.as_str()) || !names.contains(target.as_str()) || source == target {
            continue;
        }
        adj.get_mut(source.as_str()).expect("known").insert(target.as_str());
        adj.get_mut(target.as_str()).expect("known").insert(source.as_str());
    }
    let by_name: BTreeMap<&str, &DiagramTable> = tables.iter().map(|t| (t.name.as_str(), t)).collect();
    let degree = |name: &str| adj.get(name).map_or(0, BTreeSet::len);
    let by_locale = |a: &&DiagramTable, b: &&DiagramTable| locale_compare(&a.name, &b.name);

    let mut with_edges: Vec<&DiagramTable> = tables.iter().filter(|t| degree(&t.name) > 0).collect();
    with_edges.sort_by(by_locale);
    let mut isolates: Vec<&DiagramTable> = tables.iter().filter(|t| degree(&t.name) == 0).collect();
    isolates.sort_by(by_locale);

    let mut visited: BTreeSet<&str> = BTreeSet::new();
    let mut ordered: Vec<DiagramTable> = Vec::with_capacity(tables.len());
    for table in with_edges {
        if visited.contains(table.name.as_str()) {
            continue;
        }
        let mut stack = vec![table.name.as_str()];
        let mut component: Vec<&str> = Vec::new();
        while let Some(name) = stack.pop() {
            if !visited.insert(name) {
                continue;
            }
            component.push(name);
            if let Some(next) = adj.get(name) {
                stack.extend(next.iter().copied().filter(|n| !visited.contains(n)));
            }
        }
        component.sort_by(|a, b| locale_compare(a, b));
        ordered.extend(component.into_iter().filter_map(|name| by_name.get(name).map(|t| (*t).clone())));
    }
    for table in isolates {
        if !visited.contains(table.name.as_str()) {
            ordered.push(table.clone());
        }
    }
    ordered
}

pub struct LtrInput<'a> {
    pub tables: &'a [DiagramTable],
    pub positions: &'a Positions,
    pub layers: &'a [DiagramLayer],
    pub pane_width: f64,
    pub relationships: &'a [(String, String)],
}

pub struct LtrResult {
    pub positions: Positions,
    /// The visible layers with their new geometry (the caller applies it to the store).
    pub layers: Vec<DiagramLayer>,
}

/// `reflowUnassignedTables` (LTR:94): tables outside every visible layer re-grid below the layers, keeping
/// their visual order (by y, then x).
pub fn reflow_unassigned_tables(
    tables: &[DiagramTable],
    positions: &Positions,
    layers: &[DiagramLayer],
    pane_width: f64,
    y_origin: Option<f64>,
) -> Positions {
    let columns_per_row = columns_per_row_for_width(Some(pane_width));
    let assigned: BTreeSet<&str> =
        layers.iter().filter(|l| l.visible).flat_map(|l| l.table_names.iter().map(String::as_str)).collect();
    let mut unassigned: Vec<&DiagramTable> = tables.iter().filter(|t| !assigned.contains(t.name.as_str())).collect();
    if unassigned.is_empty() {
        return positions.clone();
    }
    let at = |t: &DiagramTable| positions.get(&t.name).copied().unwrap_or_default();
    unassigned.sort_by(|a, b| {
        let (pa, pb) = (at(a), at(b));
        if pa.y != pb.y {
            return pa.y.partial_cmp(&pb.y).unwrap_or(Ordering::Equal);
        }
        pa.x.partial_cmp(&pb.x).unwrap_or(Ordering::Equal)
    });

    let mut layers_bottom = MARGIN;
    for layer in layers.iter().filter(|l| l.visible) {
        if let (Some(pos), Some(height)) = (layer.position, layer.height) {
            layers_bottom = layers_bottom.max(pos.y + height);
        }
    }
    let y_origin = y_origin.unwrap_or(if layers.iter().any(|l| l.visible) { layers_bottom + GAP_Y } else { MARGIN });
    let grid = layout_diagram_tables(&grid_input(&unassigned), &grid_options(columns_per_row, MARGIN), false);

    let mut next = positions.clone();
    let y_offset = y_origin - MARGIN;
    for (name, pos) in grid {
        next.insert(name, DiagramPosition { x: pos.x, y: pos.y + y_offset });
    }
    next
}

/// A layer measured at a provisional origin (LTR:22).
struct LayerBox {
    layer: DiagramLayer,
    width: f64,
    height: f64,
    local: Positions,
}

fn empty_box(layer: DiagramLayer) -> LayerBox {
    LayerBox { layer, width: EMPTY_LAYER_WIDTH, height: EMPTY_LAYER_HEIGHT, local: Positions::new() }
}

/// `measureFreeLocal` (LTR:131): a free layer keeps its members' relative positions.
fn measure_free_local(layer: DiagramLayer, positions: &Positions, heights: &Heights) -> LayerBox {
    if layer.table_names.is_empty() {
        return empty_box(layer);
    }
    let (mut min_x, mut min_y, mut max_x, mut max_y) =
        (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    let mut absolute = Positions::new();
    for name in &layer.table_names {
        let Some(pos) = positions.get(name) else { continue };
        let height = heights.get(name).copied().unwrap_or(DEFAULT_TABLE_HEIGHT);
        absolute.insert(name.clone(), *pos);
        min_x = min_x.min(pos.x);
        min_y = min_y.min(pos.y);
        max_x = max_x.max(pos.x + CARD_WIDTH);
        max_y = max_y.max(pos.y + height);
    }
    if !min_x.is_finite() || !min_y.is_finite() {
        return empty_box(layer);
    }
    let origin_x = min_x - LAYER_CONTENT_PADDING;
    let origin_y = min_y - LAYER_HEADER_HEIGHT - LAYER_CONTENT_PADDING;
    let local = absolute
        .into_iter()
        .map(|(name, pos)| (name, DiagramPosition { x: pos.x - origin_x, y: pos.y - origin_y }))
        .collect();
    LayerBox {
        width: EMPTY_LAYER_WIDTH.max(max_x - min_x + LAYER_CONTENT_PADDING * 2.),
        height: EMPTY_LAYER_HEIGHT.max(max_y - min_y + LAYER_HEADER_HEIGHT + LAYER_CONTENT_PADDING * 2.),
        layer,
        local,
    }
}

/// `measureAutoLocal` (LTR:182): an auto layer grids its members.
fn measure_auto_local(
    layer: DiagramLayer,
    tables_by_name: &BTreeMap<&str, &DiagramTable>,
    columns_per_row: usize,
) -> LayerBox {
    if layer.table_names.is_empty() {
        return empty_box(layer);
    }
    let layer_tables: Vec<&DiagramTable> =
        layer.table_names.iter().filter_map(|n| tables_by_name.get(n.as_str()).copied()).collect();
    if layer_tables.is_empty() {
        return empty_box(layer);
    }
    let grid = layout_diagram_tables(&grid_input(&layer_tables), &grid_options(columns_per_row, 0.), false);
    let local: Positions = grid
        .into_iter()
        .map(|(name, pos)| {
            (
                name,
                DiagramPosition {
                    x: pos.x + LAYER_CONTENT_PADDING,
                    y: pos.y + LAYER_HEADER_HEIGHT + LAYER_CONTENT_PADDING,
                },
            )
        })
        .collect();

    let mut scratch = layer.clone();
    scratch.position = Some(DiagramPosition { x: 0., y: 0. });
    let heights: Heights = layer_tables.iter().map(|t| (t.name.clone(), table_card_height(t.columns.len()))).collect();
    size_layer_to_fit(&mut scratch, &local, &heights);
    LayerBox {
        width: scratch.width.unwrap_or(EMPTY_LAYER_WIDTH),
        height: scratch.height.unwrap_or(EMPTY_LAYER_HEIGHT),
        layer,
        local,
    }
}

/// `computeLtrAutoLayout` (LTR:241): visible layers pack at the top (LTR, wrapping at the pane width), tables
/// outside every visible layer grid below them. Keys are bare table names.
pub fn compute_ltr_auto_layout(input: &LtrInput) -> LtrResult {
    let columns_per_row = columns_per_row_for_width(Some(input.pane_width));
    let heights = heights_by_name(input.tables);
    let tables_by_name: BTreeMap<&str, &DiagramTable> = input.tables.iter().map(|t| (t.name.as_str(), t)).collect();
    let mut next_positions = input.positions.clone();

    let visible_layers: Vec<&DiagramLayer> = input.layers.iter().filter(|l| l.visible).collect();
    let assigned: BTreeSet<&str> =
        visible_layers.iter().flat_map(|l| l.table_names.iter().map(String::as_str)).collect();
    let ordered = order_tables_by_connectivity(input.tables, input.relationships);
    let unassigned: Vec<&DiagramTable> = ordered.iter().filter(|t| !assigned.contains(t.name.as_str())).collect();

    if visible_layers.is_empty() {
        let all: Vec<&DiagramTable> = ordered.iter().collect();
        next_positions.extend(layout_diagram_tables(&grid_input(&all), &grid_options(columns_per_row, MARGIN), false));
        return LtrResult { positions: next_positions, layers: Vec::new() };
    }

    let boxes: Vec<LayerBox> = visible_layers
        .iter()
        .map(|layer| match layer.layout_mode {
            LayerLayoutMode::Auto => {
                let members: Vec<DiagramTable> = layer
                    .table_names
                    .iter()
                    .filter_map(|n| tables_by_name.get(n.as_str()).map(|t| (*t).clone()))
                    .collect();
                let layer_tables = order_tables_by_connectivity(&members, input.relationships);
                let mut scratch = (*layer).clone();
                scratch.table_names = layer_tables.iter().map(|t| t.name.clone()).collect();
                measure_auto_local(scratch, &tables_by_name, columns_per_row)
            }
            LayerLayoutMode::Free => measure_free_local((*layer).clone(), input.positions, &heights),
        })
        .collect();

    let usable_width = CARD_WIDTH.max(input.pane_width - MARGIN * 2.);
    let (mut cursor_x, mut cursor_y, mut row_height, mut layers_bottom) = (MARGIN, MARGIN, 0f64, MARGIN);
    let mut updated: Vec<DiagramLayer> = Vec::with_capacity(boxes.len());

    for LayerBox { layer, width, height, local } in boxes {
        if cursor_x > MARGIN && cursor_x + width > MARGIN + usable_width {
            cursor_x = MARGIN;
            cursor_y += row_height + GAP_Y;
            row_height = 0.;
        }
        let mut placed = layer;
        placed.position = Some(DiagramPosition { x: cursor_x, y: cursor_y });
        placed.width = Some(width);
        placed.height = Some(height);
        for (name, pos) in local {
            next_positions.insert(name, DiagramPosition { x: cursor_x + pos.x, y: cursor_y + pos.y });
        }
        if !placed.table_names.is_empty() {
            size_layer_to_fit(&mut placed, &next_positions, &heights);
        } else {
            placed.width = Some(EMPTY_LAYER_WIDTH);
            placed.height = Some(EMPTY_LAYER_HEIGHT);
            placed.position = Some(DiagramPosition { x: cursor_x, y: cursor_y });
        }
        let final_w = placed.width.unwrap_or(width);
        let final_h = placed.height.unwrap_or(height);
        let final_pos = placed.position.unwrap_or(DiagramPosition { x: cursor_x, y: cursor_y });
        updated.push(placed);
        cursor_x = final_pos.x + final_w + GAP_X;
        row_height = row_height.max(final_h);
        layers_bottom = layers_bottom.max(final_pos.y + final_h);
    }

    if !unassigned.is_empty() {
        let grid = layout_diagram_tables(&grid_input(&unassigned), &grid_options(columns_per_row, MARGIN), false);
        let y_offset = layers_bottom + GAP_Y - MARGIN;
        for (name, pos) in grid {
            next_positions.insert(name, DiagramPosition { x: pos.x, y: pos.y + y_offset });
        }
    }
    LtrResult { positions: next_positions, layers: updated }
}

/// `sizeLayerToFit` (SL:39): the layer box around its members (moves the layer to them too). An empty layer, or
/// one whose members have no positions, gets the empty size and keeps its position.
pub fn size_layer_to_fit(layer: &mut DiagramLayer, positions: &Positions, heights: &Heights) {
    let empty = |layer: &mut DiagramLayer| {
        layer.width = Some(EMPTY_LAYER_WIDTH);
        layer.height = Some(EMPTY_LAYER_HEIGHT);
    };
    if layer.table_names.is_empty() {
        return empty(layer);
    }
    let (mut min_x, mut min_y, mut max_x, mut max_y) =
        (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for name in &layer.table_names {
        let Some(pos) = positions.get(name) else { continue };
        let height = heights.get(name).copied().unwrap_or(DEFAULT_TABLE_HEIGHT);
        min_x = min_x.min(pos.x);
        min_y = min_y.min(pos.y);
        max_x = max_x.max(pos.x + CARD_WIDTH);
        max_y = max_y.max(pos.y + height);
    }
    if !min_x.is_finite() || !min_y.is_finite() {
        return empty(layer);
    }
    layer.position = Some(DiagramPosition {
        x: min_x - LAYER_CONTENT_PADDING,
        y: min_y - LAYER_HEADER_HEIGHT - LAYER_CONTENT_PADDING,
    });
    layer.width = Some(EMPTY_LAYER_WIDTH.max(max_x - min_x + LAYER_CONTENT_PADDING * 2.));
    layer.height = Some(EMPTY_LAYER_HEIGHT.max(max_y - min_y + LAYER_HEADER_HEIGHT + LAYER_CONTENT_PADDING * 2.));
}

/// `pointInLayerBounds` (SL:75): only a visible layer with geometry holds points (edges inclusive).
pub fn point_in_layer_bounds(p: DiagramPosition, layer: &DiagramLayer) -> bool {
    let (true, Some(pos), Some(width), Some(height)) = (layer.visible, layer.position, layer.width, layer.height)
    else {
        return false;
    };
    p.x >= pos.x && p.x <= pos.x + width && p.y >= pos.y && p.y <= pos.y + height
}

/// `findLayerAtPoint` (SL:83): the last matching layer wins (it is drawn on top).
pub fn find_layer_at_point<'a>(
    p: DiagramPosition,
    layers: &'a [DiagramLayer],
    exclude: Option<&str>,
) -> Option<&'a DiagramLayer> {
    layers.iter().rev().filter(|l| exclude != Some(l.id.as_str())).find(|l| point_in_layer_bounds(p, l))
}

#[derive(Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// `rectsOverlap` (SL:6) with its 8 px gap.
fn rects_overlap(a: Rect, b: Rect) -> bool {
    const GAP: f64 = 8.;
    !(a.x + a.width + GAP <= b.x
        || b.x + b.width + GAP <= a.x
        || a.y + a.height + GAP <= b.y
        || b.y + b.height + GAP <= a.y)
}

/// `collectOccupiedRects` (SL:10) without an excluded layer: every table outside every layer (hidden ones
/// included), then every visible layer with geometry.
fn occupied_rects(layers: &[DiagramLayer], positions: &Positions, heights: &Heights) -> Vec<Rect> {
    let mut rects = Vec::new();
    for (name, pos) in positions {
        if layers.iter().any(|l| l.table_names.contains(name)) {
            continue;
        }
        rects.push(Rect {
            x: pos.x,
            y: pos.y,
            width: CARD_WIDTH,
            height: heights.get(name).copied().unwrap_or(DEFAULT_TABLE_HEIGHT),
        });
    }
    for layer in layers {
        if let (true, Some(pos), Some(width), Some(height)) = (layer.visible, layer.position, layer.width, layer.height)
        {
            rects.push(Rect { x: pos.x, y: pos.y, width, height });
        }
    }
    rects
}

/// `placeNewLayer` (SL:96): the first free slot scanning rows of 16 px-spaced steps from the top left (40 rows,
/// x up to 2400); when none is free, a row below everything. Returns (position, width, height).
pub fn place_new_layer(
    layers: &[DiagramLayer],
    positions: &Positions,
    heights: &Heights,
    size: Option<(f64, f64)>,
    start_y: Option<f64>,
) -> (DiagramPosition, f64, f64) {
    let (width, height) = size.unwrap_or((EMPTY_LAYER_WIDTH, EMPTY_LAYER_HEIGHT));
    let start_y = start_y.unwrap_or(MARGIN);
    let occupied = occupied_rects(layers, positions, heights);
    let (step_x, step_y, max_x) = (width + 16., height + 16., 2400.);
    for row in 0..40 {
        let y = start_y + f64::from(row) * step_y;
        let mut x = MARGIN;
        while x + width <= max_x {
            let candidate = Rect { x, y, width, height };
            if !occupied.iter().any(|r| rects_overlap(candidate, *r)) {
                return (DiagramPosition { x, y }, width, height);
            }
            x += step_x;
        }
    }
    (DiagramPosition { x: MARGIN, y: start_y + occupied.len() as f64 * step_y }, width, height)
}

/// `isTableCanvasVisible` (VFA:17): a table is on the canvas when no layer holds it (by id, or by raw name when
/// given and non-empty), or when the first layer holding it is visible.
pub fn is_table_canvas_visible(table_id: &str, layers: &[DiagramLayer], raw_name: Option<&str>) -> bool {
    let raw = raw_name.filter(|n| !n.is_empty());
    layers
        .iter()
        .find(|l| {
            l.table_names.iter().any(|n| n == table_id) || raw.is_some_and(|raw| l.table_names.iter().any(|n| n == raw))
        })
        .is_none_or(|l| l.visible)
}

/// `canvasVisibleTables` (SDD:481): visible by id or by bare name.
pub fn is_canvas_visible_table(table: &DiagramTable, layers: &[DiagramLayer], multi_schema: bool) -> bool {
    is_table_canvas_visible(&table.id(multi_schema), layers, None) || is_table_canvas_visible(&table.name, layers, None)
}

/// `fitAllFreeLayers` (SDD:211): size every free layer to its members.
pub fn fit_all_free_layers(layers: &mut [DiagramLayer], positions: &Positions, heights: &Heights) {
    for layer in layers.iter_mut().filter(|l| l.layout_mode == LayerLayoutMode::Free) {
        size_layer_to_fit(layer, positions, heights);
    }
}

/// `fillMissingTablePositions` (SDD:1501-1544): a table with no saved position (by id or bare name) goes under
/// its layer's members, or into the layer's content corner when none has a position, or onto a 3-column
/// fallback grid. The position is stored under the table id.
pub fn fill_missing_table_positions(
    tables: &[DiagramTable],
    positions: &mut Positions,
    layers: &[DiagramLayer],
    multi_schema: bool,
) {
    let heights = dialog_table_heights(tables, multi_schema);
    let missing: Vec<&DiagramTable> = tables
        .iter()
        .filter(|t| !positions.contains_key(&t.id(multi_schema)) && !positions.contains_key(&t.name))
        .collect();
    for table in missing {
        let key = table.id(multi_schema);
        let layer = layers
            .iter()
            .find(|l| l.table_names.contains(&key))
            .or_else(|| layers.iter().find(|l| l.table_names.contains(&table.name)));
        let pos = match layer.and_then(|l| l.position.map(|p| (l, p))) {
            Some((layer, layer_pos)) => {
                let members = layer.table_names.iter().filter(|n| positions.contains_key(*n)).count();
                if members == 0 {
                    DiagramPosition {
                        x: layer_pos.x + LAYER_CONTENT_PADDING,
                        y: layer_pos.y + LAYER_HEADER_HEIGHT + LAYER_CONTENT_PADDING,
                    }
                } else {
                    let mut max_bottom = layer_pos.y + LAYER_HEADER_HEIGHT;
                    let mut left_most = layer_pos.x + LAYER_CONTENT_PADDING;
                    for name in &layer.table_names {
                        let Some(pos) = positions.get(name) else { continue };
                        left_most = left_most.min(pos.x);
                        max_bottom = max_bottom.max(pos.y + heights.get(name).copied().unwrap_or(DEFAULT_TABLE_HEIGHT));
                    }
                    DiagramPosition { x: left_most, y: max_bottom + GAP_Y / 2. }
                }
            }
            None => {
                let count = positions.len();
                DiagramPosition {
                    x: MARGIN + (count % 3) as f64 * (CARD_WIDTH + GAP_X),
                    y: MARGIN + (count / 3) as f64 * 200.,
                }
            }
        };
        positions.insert(key, pos);
    }
}

/// What `applyInitialLayerAwareLayout` (SDD:1546) reads.
pub struct InitialLayoutInput<'a> {
    /// Every loaded table (heights come from these).
    pub all_tables: &'a [DiagramTable],
    /// The canvas-visible tables to lay out (`is_canvas_visible_table`, after the search filter).
    pub layout_tables: &'a [DiagramTable],
    pub positions: &'a Positions,
    pub layers: &'a [DiagramLayer],
    pub pane_width: f64,
    /// Canvas-visible relationships as (source table, target table).
    pub relationships: &'a [(String, String)],
    pub multi_schema: bool,
}

/// `applyInitialLayerAwareLayout` (SDD:1546-1601) minus persistence and the view fit: free layers with no member
/// position lay out as auto; positions are aliased between the bare name and the table id; layers take the
/// layout's geometry, then every free layer is size-fitted. Returns the next positions and layers.
pub fn apply_initial_layout(input: &InitialLayoutInput) -> (Positions, Vec<DiagramLayer>) {
    if input.layout_tables.is_empty() {
        return (input.positions.clone(), input.layers.to_vec());
    }
    let layers_for_layout: Vec<DiagramLayer> = input
        .layers
        .iter()
        .filter(|l| l.visible)
        .map(|l| {
            let has_member_pos = l.table_names.iter().any(|n| input.positions.contains_key(n));
            if l.layout_mode == LayerLayoutMode::Free && !has_member_pos {
                DiagramLayer { layout_mode: LayerLayoutMode::Auto, ..l.clone() }
            } else {
                l.clone()
            }
        })
        .collect();
    let result = compute_ltr_auto_layout(&LtrInput {
        tables: input.layout_tables,
        positions: input.positions,
        layers: &layers_for_layout,
        pane_width: input.pane_width,
        relationships: input.relationships,
    });

    let mut next = input.positions.clone();
    next.extend(result.positions.iter().map(|(k, v)| (k.clone(), *v)));
    for table in input.layout_tables {
        let key = table.id(input.multi_schema);
        if let Some(pos) = result.positions.get(&table.name).filter(|_| !next.contains_key(&key)) {
            next.insert(key.clone(), *pos);
        }
        if let Some(pos) = result.positions.get(&key).filter(|_| !next.contains_key(&table.name)) {
            next.insert(table.name.clone(), *pos);
        }
    }

    let mut layers = input.layers.to_vec();
    for updated in &result.layers {
        let Some(layer) = layers.iter_mut().find(|l| l.id == updated.id) else { continue };
        if updated.position.is_some() {
            layer.position = updated.position;
        }
        layer.width = updated.width;
        layer.height = updated.height;
    }
    let heights = dialog_table_heights(input.all_tables, input.multi_schema);
    fit_all_free_layers(&mut layers, &next, &heights);
    (next, layers)
}

/// `handleNodeDragStop` for a table (SDD:246-265) minus the history push, waypoint clearing and persistence:
/// the card's top-left decides the layer (`findLayerAtPoint`); a different hit layer takes the table, no hit
/// removes it from its layer; then every free layer, the new membership layer and the layer it left are size-fitted.
pub fn apply_table_drop(
    positions: &mut Positions,
    layers: &mut [DiagramLayer],
    heights: &Heights,
    table_id: &str,
    top_left: DiagramPosition,
) {
    positions.insert(table_id.to_string(), top_left);
    let holds = |l: &DiagramLayer| l.table_names.iter().any(|n| n == table_id);
    let current = layers.iter().position(holds);
    let hit = find_layer_at_point(top_left, layers, None).map(|l| l.id.clone());

    match (&hit, current) {
        (Some(hit_id), _) if current.map(|i| &layers[i].id) != Some(hit_id) => {
            // moveTableToLayer: leave the first layer holding it, join the target once.
            if let Some(i) = current {
                layers[i].table_names.retain(|n| n != table_id);
            }
            if let Some(target) = layers.iter_mut().find(|l| &l.id == hit_id) {
                if !target.table_names.iter().any(|n| n == table_id) {
                    target.table_names.push(table_id.to_string());
                }
            }
        }
        (None, Some(i)) => layers[i].table_names.retain(|n| n != table_id),
        _ => {}
    }

    fit_all_free_layers(layers, positions, heights);
    let membership = layers.iter().position(holds);
    if let Some(i) = membership {
        size_layer_to_fit(&mut layers[i], positions, heights);
    }
    if let Some(i) = current.filter(|i| Some(*i) != membership) {
        size_layer_to_fit(&mut layers[i], positions, heights);
    }
}
