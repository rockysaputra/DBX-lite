//! P4.5 Task 7: the ER diagram export. The pure part replays the `export` section of
//! `tests/fixtures/diagram-parity.json` (recorded by `scripts/gpui/diagram-parity.mjs` from `diagramFormats.ts` and
//! `diagramSvgExport.ts`) against `dbx_gpui::diagram::{export_text, export_svg, export_png}`; the dialog part drives
//! the export menu over a fake `DiagramBackend` and the test save panel. The dialog tests are written, not run
//! (they run at Build 4); the pure ones are runnable on their own.
//!
//! The panel's suggested file name is not observable through the test platform, so the default name is covered
//! by `file_names_replay_fixture` (the dialog passes `diagram_export_file_name` unchanged).

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_core::schema::TablePartitionStatus;
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::diagram::dialog::{DiagramDialog, DiagramExportFormat, DiagramPrefill};
use dbx_gpui::diagram::export_png::svg_to_png;
use dbx_gpui::diagram::export_svg::{
    build_table_diagram_svg, build_table_relationship_polylines, compute_table_diagram_canvas, current_diagram_svg,
    svg_number, ExportState, SvgLayer,
};
use dbx_gpui::diagram::export_text::{
    build_diagram_dbml, build_diagram_json, build_diagram_mermaid, diagram_export_file_name, iso_utc_millis,
    resolve_png_export_scale, JsonSnapshot, MAX_PNG_CANVAS_SIDE, MIN_PNG_EXPORT_SCALE,
};
use dbx_gpui::diagram::geometry::Point;
use dbx_gpui::diagram::layout::{is_canvas_visible_table, Positions};
use dbx_gpui::diagram::model::{
    CustomRelationship, DiagramLayer, DiagramPosition, DiagramRelationship, DiagramTable, LayerLayoutMode,
};
use dbx_gpui::diagram::scope::{DiagramBackend, DiagramScopeBackend};
use dbx_gpui::i18n::{t, t_args, I18n, Locale};
use dbx_gpui::services;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::structure::metadata::{StructureMetadataBackend, StructureTarget};
use futures::future::{FutureExt, LocalBoxFuture};
use gpui_kit::{px, size, AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use resvg::tiny_skia::Pixmap;
use serde_json::{json, Value};
use tempfile::TempDir;

const FIXTURE: &str = include_str!("fixtures/diagram-parity.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture is JSON")
}

fn array(value: &Value) -> &Vec<Value> {
    value.as_array().expect("array")
}

fn s(value: &Value) -> &str {
    value.as_str().expect("string")
}

fn num(value: &Value) -> f64 {
    value.as_f64().expect("number")
}

/// `"NaN"` and `"Infinity"` travel as strings in the fixture.
fn js_num(value: &Value) -> f64 {
    match value.as_str() {
        Some("NaN") => f64::NAN,
        Some("Infinity") => f64::INFINITY,
        Some(other) => panic!("number text {other}"),
        None => num(value),
    }
}

fn table_of(value: &Value) -> DiagramTable {
    DiagramTable {
        name: s(&value["name"]).to_string(),
        schema: value.get("schema").and_then(Value::as_str).map(str::to_string),
        columns: serde_json::from_value(value["columns"].clone()).expect("columns"),
        foreign_keys: serde_json::from_value(value["foreignKeys"].clone()).expect("foreign keys"),
        indexes: Vec::new(),
    }
}

fn tables_of(value: &Value) -> Vec<DiagramTable> {
    array(value).iter().map(table_of).collect()
}

fn rels_of(value: &Value) -> Vec<DiagramRelationship> {
    serde_json::from_value(value.clone()).expect("relationships")
}

fn positions_of(value: &Value) -> BTreeMap<String, DiagramPosition> {
    serde_json::from_value(value.clone()).expect("positions")
}

fn point_of(value: &Value) -> Point {
    Point::new(num(&value["x"]), num(&value["y"]))
}

fn svg_layers_of(value: &Value) -> Vec<SvgLayer> {
    array(value)
        .iter()
        .map(|l| SvgLayer {
            id: s(&l["id"]).to_string(),
            name: s(&l["name"]).to_string(),
            color: s(&l["color"]).to_string(),
            x: num(&l["x"]),
            y: num(&l["y"]),
            width: num(&l["width"]),
            height: num(&l["height"]),
        })
        .collect()
}

fn format_of(name: &str) -> DiagramExportFormat {
    match name {
        "svg" => DiagramExportFormat::Svg,
        "png" => DiagramExportFormat::Png,
        "json" => DiagramExportFormat::Json,
        "dbml" => DiagramExportFormat::Dbml,
        "mermaid" => DiagramExportFormat::Mermaid,
        other => panic!("format {other}"),
    }
}

// ---------------------------------------------------------------------------------------------
// Pure: fixture replays
// ---------------------------------------------------------------------------------------------

#[test]
fn formats_replay_fixture() {
    let fixture = fixture();
    let formats = &fixture["export"]["formats"];

    let text = array(&formats["text"]);
    assert!(text.len() >= 5, "{} text cases", text.len());
    for case in text {
        let name = s(&case["name"]);
        let (tables, rels) = (tables_of(&case["tables"]), rels_of(&case["rels"]));
        assert_eq!(build_diagram_dbml(&tables, &rels), s(&case["dbml"]), "dbml: {name}");
        assert_eq!(build_diagram_mermaid(&tables, &rels), s(&case["mermaid"]), "mermaid: {name}");
    }

    let json_cases = array(&formats["json"]);
    assert!(json_cases.len() >= 2);
    for case in json_cases {
        let name = s(&case["name"]);
        let tables = tables_of(&case["tables"]);
        let relationships = rels_of(&case["relationships"]);
        let positions = positions_of(&case["positions"]);
        let layers: Vec<DiagramLayer> = serde_json::from_value(case["layers"].clone()).expect("layers");
        let custom: Vec<CustomRelationship> = serde_json::from_value(case["custom"].clone()).expect("custom");
        let ids = |key: &str| -> Vec<String> { array(&case[key]).iter().map(|v| s(v).to_string()).collect() };
        let (confirms, ignores) = (ids("matchConfirms"), ids("matchIgnores"));
        let got = build_diagram_json(&JsonSnapshot {
            connection_name: s(&case["connectionName"]),
            database: s(&case["database"]),
            schema_key: s(&case["schemaKey"]),
            exported_at: s(&case["exportedAt"]),
            tables: &tables,
            relationships: &relationships,
            positions: &positions,
            layers: &layers,
            custom: &custom,
            match_confirms: &confirms,
            match_ignores: &ignores,
        });
        // The store is a `BTreeMap`, so the export orders `positions` by table order (the replay inputs are
        // pre-sorted, which Vue's insertion order reproduces). Everything else is byte-exact; the `positions`
        // keys are compared as a set (`tests` in `export_text.rs` pin the table order).
        let want = s(&case["result"]);
        let parse = |text: &str| -> Value { serde_json::from_str(text).expect("json") };
        assert_eq!(parse(&got), parse(want), "json: {name}");
        assert_eq!(got.len(), want.len(), "json length: {name}");
    }
}

#[test]
fn file_names_replay_fixture() {
    let fixture = fixture();
    let cases = array(&fixture["export"]["formats"]["fileNames"]);
    assert!(cases.len() >= 100, "{} file name cases", cases.len());
    for case in cases {
        let got = diagram_export_file_name(
            s(&case["connection"]),
            s(&case["database"]),
            s(&case["mode"]) == "engineering",
            format_of(s(&case["format"])),
        );
        assert_eq!(got, s(&case["result"]), "{case}");
    }
    // Spot checks from the spec text.
    assert_eq!(diagram_export_file_name("prod", "shop", false, DiagramExportFormat::Mermaid), "dbx-prod-shop-er.mmd");
    assert_eq!(diagram_export_file_name("", "", false, DiagramExportFormat::Svg), "dbx-diagram-table-structure.svg");
}

#[test]
fn svg_replays_fixture() {
    let fixture = fixture();
    let cases = array(&fixture["export"]["svg"]);
    assert!(cases.len() >= 8, "{} svg cases", cases.len());
    for case in cases {
        let name = s(&case["name"]);
        let tables = tables_of(&case["tables"]);
        let rels = rels_of(&case["rels"]);
        let positions = positions_of(&case["positions"]);
        let layers = svg_layers_of(&case["layers"]);
        let waypoints: BTreeMap<String, Vec<Point>> = case["waypoints"]
            .as_object()
            .expect("waypoints")
            .iter()
            .map(|(id, points)| (id.clone(), array(points).iter().map(point_of).collect()))
            .collect();

        let polylines = build_table_relationship_polylines(&rels, &positions, &tables, &waypoints);
        let expected = case["polylines"].as_object().expect("polylines");
        assert_eq!(polylines.len(), expected.len(), "polyline count: {name}");
        for (id, points) in expected {
            let got = polylines.get(id).unwrap_or_else(|| panic!("{name}: polyline {id}"));
            let want: Vec<Point> = array(points).iter().map(point_of).collect();
            assert_eq!(got, &want, "{name}: polyline {id}");
        }

        let canvas = compute_table_diagram_canvas(&tables, &positions, &layers, &polylines);
        let want = &case["canvas"];
        assert_eq!(
            (canvas.width, canvas.height, canvas.origin_x, canvas.origin_y),
            (num(&want["width"]), num(&want["height"]), num(&want["originX"]), num(&want["originY"])),
            "canvas: {name}"
        );

        let svg = build_table_diagram_svg(&tables, &rels, &positions, &polylines, &canvas, &layers);
        assert_eq!(svg, s(&case["svg"]), "svg: {name}");
    }
}

#[test]
fn empty_canvas_is_400_plus_padding() {
    let fixture = fixture();
    let empty = &array(&fixture["export"]["svg"])[0];
    assert_eq!(s(&empty["name"]), "empty");
    let canvas = compute_table_diagram_canvas(&[], &BTreeMap::new(), &[], &BTreeMap::new());
    assert_eq!((canvas.width, canvas.height, canvas.origin_x, canvas.origin_y), (440., 340., 0., 0.));
}

#[test]
fn svg_number_prints_like_js() {
    assert_eq!(svg_number(10.), "10");
    assert_eq!(svg_number(10.5), "10.5");
    assert_eq!(svg_number(10.256), "10.26");
    assert_eq!(svg_number(-3.25), "-3.25");
    assert_eq!(svg_number(-0.), "0");
}

#[test]
fn png_scale_matches_spec() {
    let fixture = fixture();
    let section = &fixture["export"]["pngScale"];
    assert_eq!(MAX_PNG_CANVAS_SIDE, num(&section["max"]));
    assert_eq!(MIN_PNG_EXPORT_SCALE, num(&section["min"]));
    for case in array(&section["cases"]) {
        let (width, height, requested) = (js_num(&case["width"]), js_num(&case["height"]), js_num(&case["requested"]));
        let want = js_num(&case["result"]);
        let got = resolve_png_export_scale(width, height, requested);
        assert!(got == want || (got.is_nan() && want.is_nan()), "{width}x{height} at {requested}: {got} vs {want}");
    }
    // `diagramFormats.spec.ts`.
    assert_eq!(resolve_png_export_scale(3000., 2000., 2.), 2.);
    assert_eq!(resolve_png_export_scale(8000., 8000., 1.), 1.);
    let scale = resolve_png_export_scale(9000., 7000., 2.);
    assert!(scale < 2. && 9000. * scale <= MAX_PNG_CANVAS_SIDE && 7000. * scale <= MAX_PNG_CANVAS_SIDE);
    let scale = resolve_png_export_scale(12000., 12000., 2.);
    assert!(scale < 2. && 12000. * scale * 12000. * scale <= MAX_PNG_CANVAS_SIDE * MAX_PNG_CANVAS_SIDE);
    let scale = resolve_png_export_scale(40000., 30000., 2.);
    assert!(scale < 1. && 40000. * scale <= MAX_PNG_CANVAS_SIDE);
    assert_eq!(resolve_png_export_scale(0., 100., 2.), 2.);
    assert_eq!(resolve_png_export_scale(100., 100., 0.), 0.);
    assert!(resolve_png_export_scale(100., 100., f64::NAN).is_nan());
}

#[test]
fn iso_utc_millis_matches_js() {
    let fixture = fixture();
    for case in array(&fixture["export"]["formats"]["iso"]) {
        let ms = case["ms"].as_i64().expect("ms");
        assert_eq!(iso_utc_millis(ms), s(&case["result"]), "{ms}");
    }
}

// ---------------------------------------------------------------------------------------------
// Pure: what is exported, the JSON shape, the PNG
// ---------------------------------------------------------------------------------------------

fn table(name: &str, columns: &[(&str, bool)], schema: Option<&str>) -> DiagramTable {
    let columns: Vec<ColumnInfo> = columns.iter().map(|(name, pk)| column(name, *pk)).collect();
    DiagramTable {
        name: name.into(),
        schema: schema.map(str::to_string),
        columns,
        foreign_keys: Vec::new(),
        indexes: Vec::new(),
    }
}

fn layer(id: &str, names: &[&str], visible: bool) -> DiagramLayer {
    DiagramLayer {
        id: id.into(),
        name: id.into(),
        color: "#3b82f6".into(),
        table_names: names.iter().map(|n| n.to_string()).collect(),
        collapsed: false,
        visible,
        layout_mode: LayerLayoutMode::Free,
        position: Some(DiagramPosition { x: 0., y: 0. }),
        width: Some(10.),
        height: Some(10.),
    }
}

fn positions_for(names: &[(&str, f64, f64)]) -> Positions {
    names.iter().map(|(name, x, y)| (name.to_string(), DiagramPosition { x: *x, y: *y })).collect()
}

/// A table in a hidden layer is exported by JSON (visible tables) and not by SVG (canvas-visible tables).
#[test]
fn svg_uses_canvas_visible_tables_json_uses_visible() {
    let tables = vec![table("users", &[("id", true)], None), table("secret_notes", &[("id", true)], None)];
    let layers = vec![layer("hidden", &["secret_notes"], false)];
    let positions = positions_for(&[("users", 40., 40.), ("secret_notes", 500., 40.)]);
    let canvas_tables: Vec<DiagramTable> =
        tables.iter().filter(|t| is_canvas_visible_table(t, &layers, false)).cloned().collect();
    assert_eq!(canvas_tables.len(), 1);

    let waypoints = BTreeMap::new();
    let svg = current_diagram_svg(&ExportState {
        all_tables: &tables,
        canvas_tables: &canvas_tables,
        canvas_relationships: &[],
        positions: &positions,
        layers: &layers,
        multi_schema: false,
        waypoints: &waypoints,
    });
    assert!(svg.contains(">users<"), "{svg}");
    assert!(!svg.contains("secret_notes"), "a hidden layer's table is not drawn");
    // The hidden layer is not drawn either.
    assert!(!svg.contains("diagram-layers"));

    let json = build_diagram_json(&JsonSnapshot {
        connection_name: "c",
        database: "d",
        schema_key: "public",
        exported_at: "2026-11-23T10:00:00.000Z",
        tables: &tables,
        relationships: &[],
        positions: &positions,
        layers: &layers,
        custom: &[],
        match_confirms: &[],
        match_ignores: &[],
    });
    assert!(json.contains("\"secret_notes\""), "JSON keeps the hidden layer's table");
    // The stored layer state is whole.
    assert!(json.contains("\"visible\": false"));
}

#[test]
fn json_has_meta_mode_table_and_omits_missing_schema() {
    let tables = vec![table("a", &[("id", true)], None), table("b", &[("id", false)], Some("sales"))];
    let json = build_diagram_json(&JsonSnapshot {
        connection_name: "Conn",
        database: "db",
        schema_key: "__all__",
        exported_at: "2026-11-23T10:00:00.000Z",
        tables: &tables,
        relationships: &[],
        positions: &BTreeMap::new(),
        layers: &[],
        custom: &[],
        match_confirms: &[],
        match_ignores: &[],
    });
    assert!(json.ends_with("}\n"));
    let parsed: Value = serde_json::from_str(&json).expect("json");
    assert_eq!(parsed["meta"]["mode"], "table");
    assert_eq!(parsed["meta"]["schema"], "__all__");
    assert_eq!(parsed["meta"]["exportedAt"], "2026-11-23T10:00:00.000Z");
    assert!(parsed["tables"][0].get("schema").is_none(), "an absent schema is omitted");
    assert_eq!(parsed["tables"][1]["schema"], "sales");
    assert_eq!(
        parsed["tables"][0]["columns"][0],
        json!({"name": "id", "dataType": "integer", "nullable": true, "primaryKey": true})
    );
    for key in ["relationships", "positions", "layers", "customRelationships", "matchConfirms", "matchIgnores"] {
        assert!(parsed.get(key).is_some(), "{key}");
    }
}

fn single_table_svg() -> String {
    let tables = vec![table("users", &[("id", true), ("email", false)], None)];
    let positions = positions_for(&[("users", 40., 40.)]);
    let waypoints = BTreeMap::new();
    current_diagram_svg(&ExportState {
        all_tables: &tables,
        canvas_tables: &tables,
        canvas_relationships: &[],
        positions: &positions,
        layers: &[],
        multi_schema: false,
        waypoints: &waypoints,
    })
}

/// One table: the corner is the `#fafafa` background and the header band holds dark text pixels (the system
/// fonts resolved: without them the text silently disappears).
#[test]
fn png_has_background_and_text_pixels() {
    let svg = single_table_svg();
    let png = svg_to_png(&svg, 1.).expect("png");
    assert!(png.bytes.starts_with(&[0x89, b'P', b'N', b'G']));
    let pixmap = Pixmap::decode_png(&png.bytes).expect("decodes");
    assert_eq!((pixmap.width(), pixmap.height()), (png.width, png.height));
    let corner = pixmap.pixel(0, 0).expect("corner");
    assert_eq!((corner.red(), corner.green(), corner.blue(), corner.alpha()), (0xfa, 0xfa, 0xfa, 0xff));
    // The card sits at (40, 40) once the canvas origin (card - padding) is removed; its header is 44 px tall.
    let (mut header_pixels, mut dark_pixels) = (0, 0);
    for y in 40..84 {
        for x in 40..400 {
            let pixel = pixmap.pixel(x, y).expect("pixel");
            header_pixels += 1;
            if pixel.red() < 150 && pixel.green() < 150 && pixel.blue() < 150 {
                dark_pixels += 1;
            }
        }
    }
    assert!(header_pixels > 0);
    assert!(dark_pixels > 0, "the table name is drawn");
    // The header fill itself differs from both white and the background.
    let fill = pixmap.pixel(300, 50).expect("header fill");
    assert_ne!((fill.red(), fill.green(), fill.blue()), (0xff, 0xff, 0xff));
    assert_ne!((fill.red(), fill.green(), fill.blue()), (0xfa, 0xfa, 0xfa));
}

/// A 40000 x 30000 diagram cannot be rasterised at 2x: the scale is clamped to the canvas limit. Only the
/// clamp math is asserted, so nothing near 800 MB is allocated.
#[test]
fn png_scale_clamped_to_canvas_limit() {
    use dbx_gpui::diagram::export_text::MAX_PNG_CANVAS_AREA;
    let scale = resolve_png_export_scale(40000., 30000., 2.);
    assert!((scale - MAX_PNG_CANVAS_SIDE / 40000.).abs() < 1e-12, "the long side is the binding limit: {scale}");
    let (width, height) = ((40000. * scale).ceil(), (30000. * scale).ceil());
    assert!(width <= MAX_PNG_CANVAS_SIDE && height <= MAX_PNG_CANVAS_SIDE && width * height <= MAX_PNG_CANVAS_AREA);
    assert_eq!(resolve_png_export_scale(100., 100., 2.), 2., "a small diagram keeps the request");
}

/// `svgToPngBlob`'s retry (DF:189-205): when the pixmap cannot be had the scale is halved, and below
/// `MIN_PNG_EXPORT_SCALE` the export fails with Vue's text. The injected budget stands in for the allocator.
#[test]
fn png_scale_halves_when_pixmap_fails() {
    use dbx_gpui::diagram::export_png::svg_to_png_with_budget;
    let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"400\" height=\"300\" viewBox=\"0 0 400 300\">\
               <rect x=\"0\" y=\"0\" width=\"400\" height=\"300\" fill=\"#123456\"/></svg>";
    // 2x is 800 x 600 = 1.92 MB: over the budget, so it halves to 1x = 400 x 300 = 480 kB.
    let png = svg_to_png_with_budget(svg, 2., 600_000).expect("png at half scale");
    assert_eq!((png.width, png.height), (400, 300));
    // 0.4 MB leaves only 0.5x (200 x 150).
    let png = svg_to_png_with_budget(svg, 2., 200_000).expect("png at quarter scale");
    assert_eq!((png.width, png.height), (200, 150));
    // Nothing fits: halved down to 0.0625, the next (0.03125) is below the minimum.
    let error = svg_to_png_with_budget(svg, 2., 10).err().expect("an error");
    assert_eq!(error, "PNG encode failed for 25x19 canvas");
}

#[test]
fn png_of_garbage_fails_like_vue() {
    let error = svg_to_png("not an svg", 2.).err().expect("an error");
    assert_eq!(error, "Failed to load SVG for PNG export");
}

// ---------------------------------------------------------------------------------------------
// Dialog: the export menu over a fake backend and the test save panel
// ---------------------------------------------------------------------------------------------

struct Yield(bool);

impl Future for Yield {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

/// users <- orders in `public` of database `app`.
#[derive(Clone, Default)]
struct Fake {
    connects: Rc<Cell<usize>>,
}

fn column(name: &str, primary_key: bool) -> ColumnInfo {
    serde_json::from_value(json!({
        "name": name, "data_type": "integer", "is_nullable": true, "column_default": null,
        "is_primary_key": primary_key, "is_unique": false, "extra": null, "comment": null,
        "numeric_precision": null, "numeric_scale": null, "character_maximum_length": null
    }))
    .expect("column")
}

fn unsupported<T: 'static>() -> LocalBoxFuture<'static, Result<T, String>> {
    async { Err("unused".to_string()) }.boxed_local()
}

impl StructureMetadataBackend for Fake {
    fn ensure_connected(&self, _: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        let connects = self.connects.clone();
        async move {
            connects.set(connects.get() + 1);
            Yield(false).await;
            Ok(())
        }
        .boxed_local()
    }
    fn columns(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        let table = t.table_name.clone();
        async move {
            Yield(false).await;
            let mut columns = vec![column("id", true)];
            if table == "orders" {
                columns.push(column("user_id", false));
            }
            Ok(columns)
        }
        .boxed_local()
    }
    fn indexes(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<IndexInfo>, String>> {
        async {
            Yield(false).await;
            Ok(Vec::new())
        }
        .boxed_local()
    }
    fn foreign_keys(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ForeignKeyInfo>, String>> {
        let table = t.table_name.clone();
        async move {
            Yield(false).await;
            if table != "orders" {
                return Ok(Vec::new());
            }
            let fk: ForeignKeyInfo = serde_json::from_value(
                json!({"name": "fk_user", "column": "user_id", "ref_table": "users", "ref_column": "id"}),
            )
            .expect("foreign key");
            Ok(vec![fk])
        }
        .boxed_local()
    }
    fn list_tables(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        async {
            Yield(false).await;
            Ok(["users", "orders"]
                .iter()
                .map(|name| TableInfo {
                    name: name.to_string(),
                    table_type: "TABLE".into(),
                    comment: None,
                    parent_schema: None,
                    parent_name: None,
                })
                .collect())
        }
        .boxed_local()
    }
    fn constraints(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ConstraintInfo>, String>> {
        unsupported()
    }
    fn triggers(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TriggerInfo>, String>> {
        unsupported()
    }
    fn table_comment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        unsupported()
    }
    fn table_owner(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        unsupported()
    }
    fn partition_status(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<TablePartitionStatus, String>> {
        unsupported()
    }
    fn mysql_auto_increment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        unsupported()
    }
    fn data_types(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        unsupported()
    }
    fn query(
        &self,
        _: &str,
        _: &str,
        _: String,
        _: Option<usize>,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
        unsupported()
    }
}

impl DiagramScopeBackend for Fake {
    fn databases(&self, _: &ConnectionConfig) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        async {
            Yield(false).await;
            Ok(vec!["app".to_string()])
        }
        .boxed_local()
    }
    fn schemas(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        async {
            Yield(false).await;
            Ok(vec!["public".to_string()])
        }
        .boxed_local()
    }
}

struct Harness {
    dialog: Entity<DiagramDialog>,
    cx: VisualTestContext,
    dir: TempDir,
}

fn open(cx: &mut TestAppContext) -> Harness {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    let settings = SettingsStore::open(services.storage.clone(), services::runtime().unwrap()).expect("settings");
    cx.update(|cx| {
        if !cx.has_global::<I18n>() {
            gpui_kit::component::init(cx);
            cx.set_global(I18n::new(Locale::En));
        }
        cx.set_global(services);
        cx.set_global(settings);
    });
    let connection: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Conn c1", "db_type": "postgres", "host": "localhost", "port": 1, "username": "", "password": "",
    }))
    .expect("config");
    let prefill = DiagramPrefill { connection_id: "c1".into(), database: "app".into(), ..Default::default() };
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let backend: Rc<dyn DiagramBackend> = Rc::new(Fake::default());
    let window = cx.add_window(move |window, cx| {
        let dialog = cx.new(|cx| DiagramDialog::new(prefill, vec![connection], backend, window, cx));
        *out.borrow_mut() = Some(dialog.clone());
        gpui_kit::component::Root::new(dialog, window, cx)
    });
    let dialog = slot.borrow_mut().take().expect("dialog");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    // Wide enough for every toolbar button to sit inside the window.
    cx.simulate_resize(size(px(2400.), px(900.)));
    let mut h = Harness { dialog, cx, dir };
    h.wait(|dialog| !dialog.is_loading() && !dialog.is_loading_scope() && dialog.tables_count() == 2);
    h
}

impl Harness {
    fn wait(&mut self, mut done: impl FnMut(&DiagramDialog) -> bool) {
        let dialog = self.dialog.clone();
        for _ in 0..800 {
            self.cx.run_until_parked();
            if self.cx.update(|_, cx| done(dialog.read(cx))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out");
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    /// The toolbar's Export menu, the row at `index` (`EXPORT_FORMATS` order: SVG, PNG, JSON, DBML, Mermaid).
    fn export(&mut self, row: &'static str) {
        self.click("diagram-export");
        self.click(row);
    }

    /// The content is built on the runtime's blocking pool, so the panel opens a little later.
    fn wait_for_panel(&mut self) {
        for _ in 0..800 {
            self.cx.run_until_parked();
            if self.cx.did_prompt_for_new_path() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the save panel never opened");
    }

    fn choose(&mut self, path: PathBuf) {
        self.cx.simulate_new_path_selection(move |_| Some(path));
        self.cx.run_until_parked();
    }

    fn toast(&mut self) -> Option<(String, u64)> {
        let dialog = self.dialog.clone();
        self.cx.update(|_, cx| dialog.read(cx).last_toast().cloned())
    }

    fn wait_for_toast(&mut self) -> (String, u64) {
        self.wait(|dialog| dialog.last_toast().is_some());
        self.toast().expect("toast")
    }

    fn idle(&mut self) {
        for _ in 0..30 {
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| entries.filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    names.sort();
    names
}

/// `if (!saved) return`: a cancelled panel writes nothing and toasts nothing.
#[gpui_kit::test]
fn cancelled_picker_writes_nothing_and_no_toast(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let before = files_in(h.dir.path());
    h.export("diagram-export-0");
    h.wait_for_panel();
    h.cx.simulate_new_path_selection(|_| None);
    h.idle();
    assert_eq!(files_in(h.dir.path()), before, "nothing was written");
    assert_eq!(h.toast(), None, "and nothing was toasted");
}

/// (The build and the write run on `services::runtime().spawn_blocking`; the thread is not observable from a
/// test, so this checks the observable result.) The SVG lands in the chosen file and the toast is `diagram.exportedFormat` with the label "Export SVG"
/// (as Vue prints it), for the default duration.
#[gpui_kit::test]
fn export_writes_the_file_and_toasts(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let target = h.dir.path().join("diagram.svg");
    h.export("diagram-export-0");
    h.wait_for_panel();
    h.choose(target.clone());
    let (message, ms) = h.wait_for_toast();
    let label = h.cx.update(|_, cx| t(cx, "diagram.exportSvg").to_string());
    assert_eq!(label, "Export SVG");
    let expected = h.cx.update(|_, cx| t_args(cx, "diagram.exportedFormat", &[("format", &label)]).to_string());
    assert_eq!((message, ms), (expected, 2_000));
    let svg = std::fs::read_to_string(&target).expect("the file exists");
    assert!(svg.starts_with("<svg "), "{svg}");
    assert!(svg.contains(">users<") && svg.contains(">orders<"));
    // The only schema is selected, so `isAllSchemasSelected` makes the ids schema-qualified, as in Vue.
    assert!(svg.contains("public.orders.user_id -&gt; public.users.id"), "{svg}");
}

/// The JSON export carries the table view's meta and the visible tables.
#[gpui_kit::test]
fn export_json_writes_the_snapshot(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let target = h.dir.path().join("diagram.json");
    h.export("diagram-export-2");
    h.wait_for_panel();
    h.choose(target.clone());
    h.wait_for_toast();
    let parsed: Value =
        serde_json::from_str(&std::fs::read_to_string(&target).expect("the file exists")).expect("json");
    assert_eq!(parsed["meta"]["mode"], "table");
    assert_eq!(parsed["meta"]["connectionName"], "Conn c1");
    assert_eq!(parsed["meta"]["database"], "app");
    assert_eq!(parsed["tables"].as_array().map(Vec::len), Some(2));
    assert_eq!(parsed["relationships"].as_array().map(Vec::len), Some(1));
    assert_eq!(parsed["matchConfirms"], json!([]));
}

/// A write that fails toasts `diagram.exportFailed` for 5000 ms (here the parent directory does not exist).
#[gpui_kit::test]
fn export_failure_toast_5000(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let target = h.dir.path().join("missing-directory").join("diagram.svg");
    h.export("diagram-export-0");
    h.wait_for_panel();
    h.choose(target.clone());
    let (message, ms) = h.wait_for_toast();
    assert_eq!(ms, 5_000);
    let prefix = h
        .cx
        .update(|_, cx| t_args(cx, "diagram.exportFailed", &[("format", "Export SVG"), ("message", "")]).to_string());
    assert!(message.starts_with(&prefix) && message.len() > prefix.len(), "{message}");
    assert!(!target.exists());
    // The logged text never carries the path: neither does the toast.
    assert!(!message.contains("missing-directory"), "{message}");
}
