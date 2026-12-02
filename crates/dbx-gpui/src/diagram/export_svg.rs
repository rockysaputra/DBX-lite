//! The ER diagram SVG (plan P4.5 Task 7): a literal port of `lib/export/diagramSvgExport.ts:49-318` (`DSE:`) for the
//! table view, and `SchemaDiagramDialog.vue:1810-1895` (`SDD:`) `currentDiagramSvg`. Pure (no GPUI types). The quirk
//! is kept: tables and positions are keyed by bare table name (`SDD:1825`), relationship endpoints by whatever the
//! relationship carries. Recorded by `scripts/gpui/diagram-parity.mjs` (section `svg`).

use std::collections::BTreeMap;

use super::geometry::{
    export_polyline, point_along_polyline, points_to_svg_path, table_card_height, Point, CARD_HEADER_HEIGHT,
    CARD_WIDTH, COLUMN_ROW_HEIGHT, MARGIN,
};
use super::layout::{dialog_table_heights, size_layer_to_fit, Positions};
use super::model::{Cardinality, DiagramLayer, DiagramPosition, DiagramRelationship, DiagramTable};
use crate::explain::js::to_fixed;
use crate::grid::edit::coercion::js_number_string;

const SOURCE_CARDINALITY_T: f64 = 0.18;
const TARGET_CARDINALITY_T: f64 = 0.82;

/// `DiagramSvgLayer` (`DSE:18`).
#[derive(Clone, Debug, PartialEq)]
pub struct SvgLayer {
    pub id: String,
    pub name: String,
    pub color: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// `DiagramCanvas` (`DSE:10`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgCanvas {
    pub width: f64,
    pub height: f64,
    pub origin_x: f64,
    pub origin_y: f64,
}

/// `escapeXml` (`DSE:49`).
pub fn escape_xml(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// `svgNumber` (`DSE:53`): integers print plain, anything else is `toFixed(2)` with the trailing zeros (and a bare
/// dot) trimmed. `toFixed` keeps the sign of a negative that rounds to zero, which then prints as `-0`.
pub fn svg_number(value: f64) -> String {
    if !value.is_finite() || value.fract() == 0. {
        return js_number_string(value);
    }
    let fixed = format!("{}{}", if value < 0. { "-" } else { "" }, to_fixed(value.abs(), 2));
    if fixed.contains('.') {
        fixed.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        fixed
    }
}

fn svg_header(canvas: &SvgCanvas) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\"><rect x=\"0\" y=\"0\" width=\"{w}\" height=\"{h}\" fill=\"#fafafa\"/>",
        w = svg_number(canvas.width),
        h = svg_number(canvas.height)
    )
}

const SANS: &str = "Arial, Helvetica, sans-serif";
const MONO: &str = "Menlo, Consolas, monospace";

/// `svgText` (`DSE:65`). The label is escaped, the attribute values are not (as in Vue).
#[allow(clippy::too_many_arguments)]
fn svg_text(
    label: &str,
    x: f64,
    y: f64,
    size: f64,
    fill: &str,
    weight: Option<&str>,
    anchor: Option<&str>,
    family: &str,
) -> String {
    let mut attrs = format!(
        "x=\"{}\" y=\"{}\" fill=\"{fill}\" font-size=\"{}\" font-family=\"{family}\" dominant-baseline=\"middle\"",
        svg_number(x),
        svg_number(y),
        js_number_string(size)
    );
    if let Some(weight) = weight {
        attrs.push_str(&format!(" font-weight=\"{weight}\""));
    }
    if let Some(anchor) = anchor {
        attrs.push_str(&format!(" text-anchor=\"{anchor}\""));
    }
    format!("<text {attrs}>{}</text>", escape_xml(label))
}

const INK: &str = "#18181b";

fn is_foreign_key_column(table: &DiagramTable, column_name: &str) -> bool {
    table.foreign_keys.iter().any(|fk| fk.column == column_name)
}

/// `buildTableRelationshipPolylines` (`DSE:126`): the stored waypoints (two points or more) or the 3-point elbow
/// between the two cards. A relationship whose endpoint has no position is left out. Positions and heights are
/// looked up by the relationship's table name (the quirk).
pub fn build_table_relationship_polylines(
    rels: &[DiagramRelationship],
    positions: &BTreeMap<String, DiagramPosition>,
    tables: &[DiagramTable],
    waypoints: &BTreeMap<String, Vec<Point>>,
) -> BTreeMap<String, Vec<Point>> {
    let heights: BTreeMap<&str, f64> =
        tables.iter().map(|t| (t.name.as_str(), table_card_height(t.columns.len()))).collect();
    let mut polylines = BTreeMap::new();
    for rel in rels {
        if let Some(stored) = waypoints.get(&rel.id).filter(|points| points.len() >= 2) {
            polylines.insert(rel.id.clone(), stored.clone());
            continue;
        }
        let (Some(source), Some(target)) = (positions.get(&rel.source_table), positions.get(&rel.target_table)) else {
            continue;
        };
        let source_height = heights.get(rel.source_table.as_str()).copied().unwrap_or_else(|| table_card_height(0));
        let target_height = heights.get(rel.target_table.as_str()).copied().unwrap_or_else(|| table_card_height(0));
        polylines.insert(rel.id.clone(), export_polyline(*source, *target, source_height, target_height));
    }
    polylines
}

/// `computeTableDiagramCanvas` (`DSE:165`): the box around the layers, the cards and the polylines, plus `MARGIN`
/// on every side. Nothing to fit gives `400 + padding` by `300 + padding`.
pub fn compute_table_diagram_canvas(
    tables: &[DiagramTable],
    positions: &BTreeMap<String, DiagramPosition>,
    layers: &[SvgLayer],
    polylines: &BTreeMap<String, Vec<Point>>,
) -> SvgCanvas {
    let padding = MARGIN;
    let (mut min_x, mut min_y, mut max_x, mut max_y) =
        (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    let mut expand = |x1: f64, y1: f64, x2: f64, y2: f64| {
        min_x = min_x.min(x1);
        min_y = min_y.min(y1);
        max_x = max_x.max(x2);
        max_y = max_y.max(y2);
    };
    for layer in layers {
        if layer.width <= 0. || layer.height <= 0. {
            continue;
        }
        expand(layer.x, layer.y, layer.x + layer.width, layer.y + layer.height);
    }
    for table in tables {
        let pos = positions.get(&table.name).copied().unwrap_or_default();
        expand(pos.x, pos.y, pos.x + CARD_WIDTH, pos.y + table_card_height(table.columns.len()));
    }
    for points in polylines.values() {
        for point in points {
            expand(point.x, point.y, point.x, point.y);
        }
    }
    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
        return SvgCanvas { width: 400. + padding, height: 300. + padding, origin_x: 0., origin_y: 0. };
    }
    SvgCanvas {
        width: (max_x - min_x + 2. * padding).ceil(),
        height: (max_y - min_y + 2. * padding).ceil(),
        origin_x: min_x - padding,
        origin_y: min_y - padding,
    }
}

/// `buildTableDiagramSvg` (`DSE:220`). The relationship path is `pointsToSvgPath` of its polyline (`SDD:1876`).
pub fn build_table_diagram_svg(
    tables: &[DiagramTable],
    rels: &[DiagramRelationship],
    positions: &BTreeMap<String, DiagramPosition>,
    polylines: &BTreeMap<String, Vec<Point>>,
    canvas: &SvgCanvas,
    layers: &[SvgLayer],
) -> String {
    let mut parts: Vec<String> = vec![svg_header(canvas)];
    parts.push(format!(
        "<g transform=\"translate({} {})\">",
        svg_number(-canvas.origin_x),
        svg_number(-canvas.origin_y)
    ));

    let drawn: Vec<&SvgLayer> = layers.iter().filter(|l| l.width > 0. && l.height > 0.).collect();
    if !drawn.is_empty() {
        parts.push("<g class=\"diagram-layers\">".into());
        for layer in drawn {
            let fill = if layer.color.is_empty() { "#9ca3af" } else { layer.color.as_str() };
            parts.push(format!(
                "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"8\" fill=\"{f}\" fill-opacity=\"0.08\" stroke=\"{f}\" stroke-opacity=\"0.55\" stroke-width=\"1.5\"/>",
                svg_number(layer.x),
                svg_number(layer.y),
                svg_number(layer.width),
                svg_number(layer.height),
                f = escape_xml(fill)
            ));
            parts.push(svg_text(&layer.name, layer.x + 12., layer.y + 18., 12., fill, Some("600"), None, SANS));
        }
        parts.push("</g>".into());
    }

    parts.push("<g fill=\"none\" stroke=\"#2563eb\" stroke-opacity=\"0.58\" stroke-width=\"1.6\">".into());
    for rel in rels {
        let Some(points) = polylines.get(&rel.id) else { continue };
        let path = points_to_svg_path(points);
        if path.is_empty() {
            continue;
        }
        parts.push(format!(
            "<path d=\"{}\"><title>{}</title></path>",
            escape_xml(&path),
            escape_xml(&format!(
                "{}.{} -> {}.{}",
                rel.source_table, rel.source_column, rel.target_table, rel.target_column
            ))
        ));
    }
    parts.push("</g>".into());

    parts.push("<g class=\"diagram-cardinality\">".into());
    let label = |c: Cardinality| if c == Cardinality::One { "1" } else { "N" };
    for rel in rels {
        let Some(points) = polylines.get(&rel.id).filter(|points| points.len() >= 2) else { continue };
        let source = point_along_polyline(points, SOURCE_CARDINALITY_T);
        let target = point_along_polyline(points, TARGET_CARDINALITY_T);
        parts.push(svg_text(
            label(rel.source_cardinality),
            source.x,
            source.y,
            11.,
            INK,
            Some("700"),
            Some("middle"),
            SANS,
        ));
        parts.push(svg_text(
            label(rel.target_cardinality),
            target.x,
            target.y,
            11.,
            INK,
            Some("700"),
            Some("middle"),
            SANS,
        ));
    }
    parts.push("</g>".into());

    let card_width = js_number_string(CARD_WIDTH);
    let header_height = js_number_string(CARD_HEADER_HEIGHT);
    for table in tables {
        let position = positions.get(&table.name).copied().unwrap_or_default();
        let height = table_card_height(table.columns.len());
        parts.push(format!("<g transform=\"translate({} {})\">", svg_number(position.x), svg_number(position.y)));
        parts.push(format!(
            "<rect width=\"{card_width}\" height=\"{}\" rx=\"6\" fill=\"#ffffff\" stroke=\"#d4d4d8\"/>",
            svg_number(height)
        ));
        parts.push(format!("<rect width=\"{card_width}\" height=\"{header_height}\" rx=\"6\" fill=\"#f4f4f5\"/>"));
        parts.push(format!("<path d=\"M 0 {header_height} H {card_width}\" stroke=\"#e4e4e7\"/>"));
        parts.push(svg_text(&table.name, 36., CARD_HEADER_HEIGHT / 2., 13., INK, Some("600"), None, SANS));
        parts.push(svg_text(
            &table.columns.len().to_string(),
            CARD_WIDTH - 18.,
            CARD_HEADER_HEIGHT / 2.,
            10.,
            "#52525b",
            None,
            Some("end"),
            SANS,
        ));
        for (index, column) in table.columns.iter().enumerate() {
            let row_top = CARD_HEADER_HEIGHT + index as f64 * COLUMN_ROW_HEIGHT;
            let row_center = row_top + COLUMN_ROW_HEIGHT / 2.;
            parts.push(format!("<path d=\"M 0 {} H {card_width}\" stroke=\"#f0f0f1\"/>", svg_number(row_top)));
            if column.is_primary_key {
                parts.push(svg_text("PK", 14., row_center, 9., "#d97706", Some("700"), None, SANS));
            } else if is_foreign_key_column(table, &column.name) {
                parts.push(svg_text("FK", 14., row_center, 9., "#2563eb", Some("700"), None, SANS));
            }
            parts.push(svg_text(&column.name, 38., row_center, 11., INK, None, None, MONO));
            parts.push(svg_text(
                &column.data_type,
                CARD_WIDTH - 12.,
                row_center,
                10.,
                "#71717a",
                None,
                Some("end"),
                SANS,
            ));
        }
        parts.push("</g>".into());
    }

    parts.push("</g>".into());
    parts.push("</svg>".into());
    parts.concat()
}

/// What `currentDiagramSvg` reads from the dialog. `all_tables` is `tables.value` (for the card heights),
/// `canvas_tables` and `canvas_relationships` are `canvasVisibleTables` and `canvasVisibleRelationships`.
pub struct ExportState<'a> {
    pub all_tables: &'a [DiagramTable],
    pub canvas_tables: &'a [DiagramTable],
    pub canvas_relationships: &'a [DiagramRelationship],
    pub positions: &'a Positions,
    pub layers: &'a [DiagramLayer],
    pub multi_schema: bool,
    pub waypoints: &'a BTreeMap<String, Vec<Point>>,
}

/// `exportSvgLayers` (`SDD:1810`): the visible layers, a missing position or size reading as 0.
pub fn export_svg_layers(layers: &[DiagramLayer]) -> Vec<SvgLayer> {
    layers
        .iter()
        .filter(|layer| layer.visible)
        .map(|layer| SvgLayer {
            id: layer.id.clone(),
            name: layer.name.clone(),
            color: layer.color.clone(),
            x: layer.position.map_or(0., |p| p.x),
            y: layer.position.map_or(0., |p| p.y),
            width: layer.width.unwrap_or(0.),
            height: layer.height.unwrap_or(0.),
        })
        .collect()
}

/// `currentDiagramSvg` for the table view (`SDD:1860-1895`). `prepareTableDiagramExportGeometry` size-fits every
/// visible layer to its members; Vue does that on its own state, here it is done on a copy (R10).
pub fn current_diagram_svg(state: &ExportState) -> String {
    let heights = dialog_table_heights(state.all_tables, state.multi_schema);
    let mut fitted: Vec<DiagramLayer> = state.layers.to_vec();
    for layer in fitted.iter_mut().filter(|layer| layer.visible) {
        size_layer_to_fit(layer, state.positions, &heights);
    }
    let layers = export_svg_layers(&fitted);
    let polylines = build_table_relationship_polylines(
        state.canvas_relationships,
        state.positions,
        state.canvas_tables,
        state.waypoints,
    );
    let canvas = compute_table_diagram_canvas(state.canvas_tables, state.positions, &layers, &polylines);
    build_table_diagram_svg(
        state.canvas_tables,
        state.canvas_relationships,
        state.positions,
        &polylines,
        &canvas,
        &layers,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_number_cases() {
        assert_eq!(svg_number(10.), "10");
        assert_eq!(svg_number(10.5), "10.5");
        assert_eq!(svg_number(10.256), "10.26");
        assert_eq!(svg_number(10.001), "10");
        assert_eq!(svg_number(-3.25), "-3.25");
        assert_eq!(svg_number(-0.001), "-0");
        assert_eq!(svg_number(-0.), "0");
        assert_eq!(svg_number(100.1), "100.1");
    }

    #[test]
    fn escape_covers_the_five() {
        assert_eq!(escape_xml("a&b<c>\"d'"), "a&amp;b&lt;c&gt;&quot;d&apos;");
    }
}
