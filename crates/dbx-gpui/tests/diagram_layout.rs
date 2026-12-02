//! Replays the `layout` section of `tests/fixtures/diagram-parity.json` (recorded by `scripts/gpui/diagram-parity.mjs`
//! from `ltr-auto-layout.ts`, `size-layer.ts` and `vue-flow-adapter.ts`) against `dbx_gpui::diagram::layout`
//! (plan P4.5 Task 2), plus the dialog helpers stated directly. Pure: no GPUI context.

use std::collections::BTreeMap;

use dbx_gpui::diagram::geometry::{
    table_card_height, CARD_WIDTH, EMPTY_LAYER_HEIGHT, EMPTY_LAYER_WIDTH, GAP_X, GAP_Y, LAYER_CONTENT_PADDING,
    LAYER_HEADER_HEIGHT, MARGIN,
};
use dbx_gpui::diagram::layout::{
    apply_initial_layout, apply_table_drop, compute_ltr_auto_layout, dialog_table_heights,
    fill_missing_table_positions, find_layer_at_point, is_table_canvas_visible, order_tables_by_connectivity,
    place_new_layer, reflow_unassigned_tables, size_layer_to_fit, InitialLayoutInput, LtrInput,
};
use dbx_gpui::diagram::model::{locale_compare, DiagramLayer, DiagramPosition, DiagramTable, LayerLayoutMode};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/diagram-parity.json");
const EPS: f64 = 1e-9;

type Positions = BTreeMap<String, DiagramPosition>;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture is JSON")
}

fn array(value: &Value) -> &Vec<Value> {
    value.as_array().expect("array")
}

fn num(value: &Value) -> f64 {
    value.as_f64().expect("number")
}

fn s(value: &Value) -> &str {
    value.as_str().expect("string")
}

fn table_of(value: &Value) -> DiagramTable {
    DiagramTable {
        name: s(&value["name"]).to_string(),
        schema: value.get("schema").and_then(Value::as_str).map(str::to_string),
        columns: serde_json::from_value(value["columns"].clone()).expect("columns"),
        foreign_keys: Vec::new(),
        indexes: Vec::new(),
    }
}

fn tables_of(value: &Value) -> Vec<DiagramTable> {
    array(value).iter().map(table_of).collect()
}

fn layers_of(value: &Value) -> Vec<DiagramLayer> {
    serde_json::from_value(value.clone()).expect("layers")
}

fn positions_of(value: &Value) -> Positions {
    serde_json::from_value(value.clone()).expect("positions")
}

fn heights_of(value: &Value) -> BTreeMap<String, f64> {
    serde_json::from_value(value.clone()).expect("heights")
}

fn rels_of(value: &Value) -> Vec<(String, String)> {
    array(value).iter().map(|r| (s(&r["sourceTable"]).to_string(), s(&r["targetTable"]).to_string())).collect()
}

fn pos(x: f64, y: f64) -> DiagramPosition {
    DiagramPosition { x, y }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < EPS
}

fn assert_positions(actual: &Positions, expected: &Positions, what: &str) {
    assert_eq!(actual.keys().collect::<Vec<_>>(), expected.keys().collect::<Vec<_>>(), "{what}: keys");
    for (name, e) in expected {
        let a = actual[name];
        assert!(close(a.x, e.x) && close(a.y, e.y), "{what}: {name} is {a:?}, want {e:?}");
    }
}

fn opt_close(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => close(a, b),
        (None, None) => true,
        _ => false,
    }
}

fn assert_layer(actual: &DiagramLayer, expected: &DiagramLayer, what: &str) {
    assert_eq!(actual.id, expected.id, "{what}");
    assert_eq!(actual.table_names, expected.table_names, "{what}: {} members", actual.id);
    assert_eq!(actual.layout_mode, expected.layout_mode, "{what}: mode");
    let same_pos = match (actual.position, expected.position) {
        (Some(a), Some(e)) => close(a.x, e.x) && close(a.y, e.y),
        (None, None) => true,
        _ => false,
    };
    assert!(
        same_pos && opt_close(actual.width, expected.width) && opt_close(actual.height, expected.height),
        "{what}: {} geometry {actual:?} vs {expected:?}",
        actual.id
    );
}

fn layer(id: &str, names: &[&str], mode: LayerLayoutMode, geometry: Option<(f64, f64, f64, f64)>) -> DiagramLayer {
    DiagramLayer {
        id: id.to_string(),
        name: id.to_string(),
        color: "#3b82f6".to_string(),
        table_names: names.iter().map(|n| n.to_string()).collect(),
        collapsed: false,
        visible: true,
        layout_mode: mode,
        position: geometry.map(|(x, y, _, _)| pos(x, y)),
        width: geometry.map(|(_, _, w, _)| w),
        height: geometry.map(|(_, _, _, h)| h),
    }
}

fn table(name: &str, columns: usize) -> DiagramTable {
    table_of(&serde_json::json!({ "name": name, "columns": (0..columns).map(|i| serde_json::json!({
        "name": format!("c{i}"), "data_type": "integer", "is_nullable": true, "column_default": null,
        "is_primary_key": false, "is_unique": false, "extra": null, "comment": null,
        "numeric_precision": null, "numeric_scale": null, "character_maximum_length": null
    })).collect::<Vec<_>>() }))
}

#[test]
fn ltr_cases_replay_fixture() {
    let fixture = fixture();
    let layout = &fixture["layout"];
    let cases = array(&layout["ltr"]);
    assert!(cases.len() >= 11);
    for case in cases {
        let input = &case["input"];
        let (tables, layers, rels) =
            (tables_of(&input["tables"]), layers_of(&input["layers"]), rels_of(&input["relationships"]));
        let positions = positions_of(&input["positions"]);
        let actual = compute_ltr_auto_layout(&LtrInput {
            tables: &tables,
            positions: &positions,
            layers: &layers,
            pane_width: num(&input["paneWidth"]),
            relationships: &rels,
        });
        let what = s(&case["name"]).to_string();
        assert_positions(&actual.positions, &positions_of(&case["result"]["positions"]), &what);
        let expected_layers = layers_of(&case["result"]["layers"]);
        assert_eq!(actual.layers.len(), expected_layers.len(), "{what}: layer count");
        for (a, e) in actual.layers.iter().zip(&expected_layers) {
            assert_layer(a, e, &what);
        }
    }
    for case in array(&layout["reflow"]) {
        let input = &case["input"];
        let (tables, layers) = (tables_of(&input["tables"]), layers_of(&input["layers"]));
        let actual = reflow_unassigned_tables(
            &tables,
            &positions_of(&input["positions"]),
            &layers,
            num(&input["paneWidth"]),
            input["yOrigin"].as_f64(),
        );
        assert_positions(&actual, &positions_of(&case["result"]), s(&case["name"]));
    }
}

#[test]
fn order_by_connectivity_uses_locale_compare() {
    let fixture = fixture();
    for case in array(&fixture["layout"]["order"]) {
        let tables: Vec<DiagramTable> = array(&case["names"]).iter().map(|n| table(s(n), 2)).collect();
        let rels: Vec<(String, String)> =
            array(&case["rels"]).iter().map(|r| (s(&r[0]).to_string(), s(&r[1]).to_string())).collect();
        let actual: Vec<String> = order_tables_by_connectivity(&tables, &rels).into_iter().map(|t| t.name).collect();
        let expected: Vec<String> = array(&case["result"]).iter().map(|n| s(n).to_string()).collect();
        assert_eq!(actual, expected, "{}", case["name"]);
    }
    // Isolates sort with `localeCompare`: punctuation, then lowercase before uppercase on a tie, not code points.
    let tables: Vec<DiagramTable> = ["Zeta", "alpha", "_x"].iter().map(|n| table(n, 1)).collect();
    let ordered: Vec<String> =
        order_tables_by_connectivity(&tables, &[("none".into(), "none".into())]).into_iter().map(|t| t.name).collect();
    let mut by_locale = vec!["Zeta".to_string(), "alpha".into(), "_x".into()];
    by_locale.sort_by(|a, b| locale_compare(a, b));
    assert_eq!(ordered, by_locale);
    assert_eq!(by_locale, ["_x", "alpha", "Zeta"]);
}

#[test]
fn size_layer_to_fit_cases() {
    let fixture = fixture();
    for case in array(&fixture["layout"]["sizeLayer"]) {
        let mut actual = layers_of(&Value::Array(vec![case["layer"].clone()])).remove(0);
        size_layer_to_fit(&mut actual, &positions_of(&case["positions"]), &heights_of(&case["heights"]));
        assert_layer(&actual, &layers_of(&Value::Array(vec![case["result"].clone()]))[0], s(&case["name"]));
    }
    // An empty layer is 240x60 and keeps its position; header 40 and padding 20 frame the members.
    let mut empty = layer("e", &[], LayerLayoutMode::Free, Some((7., 8., 999., 999.)));
    size_layer_to_fit(&mut empty, &Positions::new(), &BTreeMap::new());
    assert_eq!(
        (empty.width, empty.height, empty.position),
        (Some(EMPTY_LAYER_WIDTH), Some(EMPTY_LAYER_HEIGHT), Some(pos(7., 8.)))
    );
    assert_eq!((EMPTY_LAYER_WIDTH, EMPTY_LAYER_HEIGHT), (240., 60.));
    let mut one = layer("o", &["a"], LayerLayoutMode::Free, None);
    let positions: Positions = [("a".to_string(), pos(100., 200.))].into();
    size_layer_to_fit(&mut one, &positions, &[("a".to_string(), 150.)].into());
    assert_eq!(
        one.position,
        Some(pos(100. - LAYER_CONTENT_PADDING, 200. - LAYER_HEADER_HEIGHT - LAYER_CONTENT_PADDING))
    );
    assert_eq!(one.width, Some(CARD_WIDTH + 2. * LAYER_CONTENT_PADDING));
    assert_eq!(one.height, Some(150. + LAYER_HEADER_HEIGHT + 2. * LAYER_CONTENT_PADDING));
}

#[test]
fn place_new_layer_avoids_overlap_and_exhausts_rows() {
    let fixture = fixture();
    for case in array(&fixture["layout"]["placeLayer"]) {
        let options = &case["options"];
        let size = (!options.is_null()).then(|| (num(&options["width"]), num(&options["height"])));
        let (position, width, height) = place_new_layer(
            &layers_of(&case["layers"]),
            &positions_of(&case["positions"]),
            &heights_of(&case["heights"]),
            size,
            options["startY"].as_f64(),
        );
        let expected = &case["result"];
        let what = s(&case["name"]);
        assert!(
            close(position.x, num(&expected["position"]["x"])) && close(position.y, num(&expected["position"]["y"])),
            "{what}: {position:?} vs {expected}"
        );
        assert!(close(width, num(&expected["width"])) && close(height, num(&expected["height"])), "{what}");
    }
    // Exhaustion: forty full-width rows leave nothing, so the layer goes below everything.
    let wall: Vec<DiagramLayer> = (0..40)
        .map(|i| layer(&format!("w{i}"), &[], LayerLayoutMode::Free, Some((40., 40. + f64::from(i) * 76., 2400., 60.))))
        .collect();
    let (position, w, h) = place_new_layer(&wall, &Positions::new(), &BTreeMap::new(), None, None);
    assert_eq!((position, w, h), (pos(MARGIN, MARGIN + 40. * 76.), 240., 60.));
    // An empty canvas starts at the margin, and the next layer sits one step right of the first.
    let first = layer("a", &[], LayerLayoutMode::Free, Some((MARGIN, MARGIN, 240., 60.)));
    assert_eq!(place_new_layer(&[], &Positions::new(), &BTreeMap::new(), None, None).0, pos(MARGIN, MARGIN));
    assert_eq!(
        place_new_layer(&[first], &Positions::new(), &BTreeMap::new(), None, None).0,
        pos(MARGIN + 240. + 16., MARGIN)
    );
}

#[test]
fn find_layer_at_point_last_match_wins() {
    let fixture = fixture();
    let block = &fixture["layout"]["findLayer"];
    let layers = layers_of(&block["layers"]);
    for case in array(&block["cases"]) {
        let found = find_layer_at_point(
            pos(num(&case["point"]["x"]), num(&case["point"]["y"])),
            &layers,
            case["exclude"].as_str(),
        )
        .map(|l| l.id.as_str());
        assert_eq!(found, case["result"].as_str(), "{case}");
    }
    // Overlapping layers: the later one is on top; hidden and geometry-less layers never match.
    let layers = vec![
        layer("under", &[], LayerLayoutMode::Free, Some((0., 0., 100., 100.))),
        layer("over", &[], LayerLayoutMode::Free, Some((50., 50., 100., 100.))),
    ];
    assert_eq!(find_layer_at_point(pos(60., 60.), &layers, None).map(|l| l.id.as_str()), Some("over"));
    assert_eq!(find_layer_at_point(pos(60., 60.), &layers, Some("over")).map(|l| l.id.as_str()), Some("under"));
    assert_eq!(find_layer_at_point(pos(10., 10.), &layers, None).map(|l| l.id.as_str()), Some("under"));
}

#[test]
fn canvas_visibility_cases_replay_fixture() {
    let fixture = fixture();
    let block = &fixture["layout"]["canvasVisible"];
    let layers = layers_of(&block["layers"]);
    for case in array(&block["cases"]) {
        assert_eq!(
            is_table_canvas_visible(s(&case["id"]), &layers, case["raw"].as_str()),
            case["result"].as_bool().expect("bool"),
            "{case}"
        );
    }
}

fn free_layer(id: &str, names: &[&str]) -> DiagramLayer {
    layer(id, names, LayerLayoutMode::Free, None)
}

#[test]
fn apply_table_drop_moves_membership() {
    let heights: BTreeMap<String, f64> = ["a", "b", "c"].iter().map(|n| (n.to_string(), 100.)).collect();
    let mut positions: Positions =
        [("a".into(), pos(100., 100.)), ("b".into(), pos(100., 300.)), ("c".into(), pos(1000., 100.))].into();
    let mut layers = vec![
        layer("A", &["a", "b"], LayerLayoutMode::Free, Some((80., 40., 400., 400.))),
        layer("B", &["c"], LayerLayoutMode::Free, Some((980., 40., 400., 200.))),
    ];
    // Drop `a` with its top-left inside layer B.
    apply_table_drop(&mut positions, &mut layers, &heights, "a", pos(1100., 150.));
    assert_eq!(positions["a"], pos(1100., 150.));
    assert_eq!(layers[0].table_names, ["b"]);
    assert_eq!(layers[1].table_names, ["c", "a"]);
    // Both free layers are re-fitted: A around `b` alone, B around `c` and the dropped `a`.
    assert_eq!(
        (layers[0].position, layers[0].width, layers[0].height),
        (Some(pos(80., 240.)), Some(400.), Some(100. + 40. + 40.))
    );
    assert_eq!(
        (layers[1].position, layers[1].width, layers[1].height),
        (Some(pos(980., 40.)), Some(1460. - 1000. + 40.), Some(250. - 100. + 40. + 40.))
    );
    // Dropping onto the layer it is already in keeps one membership.
    apply_table_drop(&mut positions, &mut layers, &heights, "a", pos(1100., 160.));
    assert_eq!(layers[1].table_names, ["c", "a"]);
}

#[test]
fn apply_table_drop_outside_removes_membership() {
    let heights: BTreeMap<String, f64> = [("a".to_string(), 100.), ("b".to_string(), 100.)].into();
    let mut positions: Positions = [("a".into(), pos(100., 100.)), ("b".into(), pos(100., 300.))].into();
    let mut layers = vec![layer("A", &["a", "b"], LayerLayoutMode::Free, Some((80., 40., 400., 400.)))];
    apply_table_drop(&mut positions, &mut layers, &heights, "a", pos(2000., 2000.));
    assert_eq!(layers[0].table_names, ["b"]);
    assert_eq!(positions["a"], pos(2000., 2000.));
    // The layer it left is size-fitted around what remains.
    assert_eq!(layers[0].position, Some(pos(80., 300. - 60.)));
    // An auto layer is not re-fitted by the sweep, but it is when it is the layer the table left.
    let mut positions: Positions = [("a".into(), pos(100., 100.)), ("b".into(), pos(100., 300.))].into();
    let mut layers = vec![layer("A", &["a", "b"], LayerLayoutMode::Auto, Some((80., 40., 999., 999.)))];
    apply_table_drop(&mut positions, &mut layers, &heights, "a", pos(2000., 2000.));
    assert_eq!(layers[0].height, Some(100. + 40. + 40.));
}

#[test]
fn fill_missing_positions_puts_table_under_layer_members() {
    let tables = vec![table("a", 3), table("b", 1), table("c", 1)];
    let mut positions: Positions = [("a".into(), pos(120., 100.))].into();
    let layers = vec![layer("L", &["a", "b"], LayerLayoutMode::Free, Some((100., 40., 400., 300.)))];
    fill_missing_table_positions(&tables, &mut positions, &layers, false);
    // `b` goes under `a`: leftmost member x, below the lowest member bottom plus half a gap.
    assert_eq!(positions["b"], pos(100. + LAYER_CONTENT_PADDING, 100. + table_card_height(3) + GAP_Y / 2.));
    // `c` is in no layer: the 3-column fallback grid, by the count of positions at that moment (2).
    assert_eq!(positions["c"], pos(MARGIN + 2. * (CARD_WIDTH + GAP_X), MARGIN));

    // A layer with no member positions takes the table into its content corner.
    let mut positions = Positions::new();
    let layers = vec![layer("L", &["b"], LayerLayoutMode::Free, Some((100., 40., 400., 300.)))];
    fill_missing_table_positions(&[table("b", 1)], &mut positions, &layers, false);
    assert_eq!(positions["b"], pos(100. + LAYER_CONTENT_PADDING, 40. + LAYER_HEADER_HEIGHT + LAYER_CONTENT_PADDING));

    // A table with a bare-name position is not missing; multi-schema keys the new one by id.
    let mut positions: Positions = [("t".into(), pos(5., 5.))].into();
    let tables = vec![
        table_of(&serde_json::json!({ "name": "t", "schema": "s", "columns": [] })),
        table_of(&serde_json::json!({ "name": "u", "schema": "s", "columns": [] })),
    ];
    fill_missing_table_positions(&tables, &mut positions, &[], true);
    assert_eq!(positions.keys().collect::<Vec<_>>(), ["s.u", "t"]);
}

#[test]
fn free_layer_without_members_lays_out_as_auto() {
    let tables = vec![table("a", 2), table("b", 2), table("c", 2)];
    // The free layer has members but none has a saved position, so it lays out as auto (a grid), not at the origin.
    let layers = vec![free_layer("F", &["a", "b"])];
    let positions = Positions::new();
    let (next, out_layers) = apply_initial_layout(&InitialLayoutInput {
        all_tables: &tables,
        layout_tables: &tables,
        positions: &positions,
        layers: &layers,
        pane_width: 1400.,
        relationships: &[],
        multi_schema: false,
    });
    let (a, b) = (next["a"], next["b"]);
    assert_eq!(a.x, MARGIN + LAYER_CONTENT_PADDING);
    assert_eq!(b.x, a.x + CARD_WIDTH + GAP_X);
    assert_eq!(a.y, MARGIN + LAYER_HEADER_HEIGHT + LAYER_CONTENT_PADDING);
    // The layer keeps its own mode in the store (the auto treatment is for this pass only) and is fitted.
    assert_eq!(out_layers[0].layout_mode, LayerLayoutMode::Free);
    assert_eq!(out_layers[0].position, Some(pos(MARGIN, MARGIN)));
    assert_eq!(out_layers[0].width, Some(2. * CARD_WIDTH + GAP_X + 2. * LAYER_CONTENT_PADDING));
    // `c` is outside every layer: a grid row below the layers.
    assert!(next["c"].y > out_layers[0].position.unwrap().y + out_layers[0].height.unwrap());
}

#[test]
fn initial_layout_aliases_table_ids_in_multi_schema_mode() {
    let tables = vec![table_of(&serde_json::json!({ "name": "t", "schema": "s", "columns": [] }))];
    let (next, _) = apply_initial_layout(&InitialLayoutInput {
        all_tables: &tables,
        layout_tables: &tables,
        positions: &Positions::new(),
        layers: &[],
        pane_width: 1400.,
        relationships: &[],
        multi_schema: true,
    });
    assert_eq!(next["t"], next["s.t"]);
    assert_eq!(dialog_table_heights(&tables, true)["s.t"], table_card_height(0));
}

/// A small seeded generator (xorshift), so the random sets are reproducible without a dependency.
struct Seed(u64);

impl Seed {
    fn next(&mut self, below: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % below
    }
}

#[test]
fn ltr_layout_never_overlaps() {
    for seed in 1..=40u64 {
        let mut rng = Seed(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let count = 2 + rng.next(30) as usize;
        let tables: Vec<DiagramTable> = (0..count).map(|i| table(&format!("t{i}"), rng.next(40) as usize)).collect();
        let rels: Vec<(String, String)> = (0..rng.next(count as u64 * 2))
            .map(|_| (format!("t{}", rng.next(count as u64)), format!("t{}", rng.next(count as u64))))
            .collect();
        // Half the sets put the first few tables into auto layers.
        let mut layers = Vec::new();
        if seed % 2 == 0 {
            let split = 1 + rng.next(count as u64 - 1) as usize;
            let names: Vec<String> = (0..split).map(|i| format!("t{i}")).collect();
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            layers.push(layer("auto", &refs, LayerLayoutMode::Auto, None));
        }
        let pane_width = [400., 900., 1400., 3000.][rng.next(4) as usize];
        let result = compute_ltr_auto_layout(&LtrInput {
            tables: &tables,
            positions: &Positions::new(),
            layers: &layers,
            pane_width,
            relationships: &rels,
        });

        let rects: Vec<(String, f64, f64, f64)> = tables
            .iter()
            .map(|t| {
                let p = result.positions[&t.name];
                (t.name.clone(), p.x, p.y, table_card_height(t.columns.len()))
            })
            .collect();
        for (i, (an, ax, ay, ah)) in rects.iter().enumerate() {
            for (bn, bx, by, bh) in &rects[i + 1..] {
                let overlap = ax < &(bx + CARD_WIDTH) && bx < &(ax + CARD_WIDTH) && ay < &(by + bh) && by < &(ay + ah);
                assert!(!overlap, "seed {seed}: {an} overlaps {bn}");
            }
        }
        // Every table also sits inside its layer box.
        for l in &result.layers {
            let (lp, lw, lh) = (l.position.expect("placed"), l.width.expect("width"), l.height.expect("height"));
            for name in &l.table_names {
                let p = result.positions[name];
                assert!(
                    p.x >= lp.x && p.x + CARD_WIDTH <= lp.x + lw && p.y >= lp.y && p.y <= lp.y + lh,
                    "seed {seed}: {name} outside its layer"
                );
            }
        }
    }
}
