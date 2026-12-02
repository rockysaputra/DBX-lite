//! Replays the `constants` and `router` sections of `tests/fixtures/diagram-parity.json` (recorded by
//! `scripts/gpui/diagram-parity.mjs` from `diagram-constants.ts`, `edge-obstacle-router.ts`, `vue-flow-adapter.ts`
//! and `RelationshipEdge.vue`) against `dbx_gpui::diagram::geometry` (plan P4.5 Task 2), plus the rules stated
//! directly. Pure: no GPUI context.

use dbx_gpui::diagram::geometry::{
    align_waypoints_to_endpoints, columns_per_row_for_width, endpoint_rects_from_obstacles, export_polyline,
    handle_anchor, handles_from_waypoints, path_hits_obstacles, path_skims_endpoints, pick_handles,
    point_along_polyline, points_to_svg_path, polyline_length, route_edge, route_orthogonal_around_obstacles,
    table_card_height, HandleSide, ObstacleKind, ObstacleRect, Point, RouteInput, CARD_BOTTOM_PADDING,
    CARD_HEADER_HEIGHT, CARD_WIDTH, COLUMN_ROW_HEIGHT, EDGE_ROUTE_OFFSET, EDGE_STROKE_HOVER, EDGE_STROKE_IDLE,
    EMPTY_LAYER_HEIGHT, EMPTY_LAYER_WIDTH, GAP_X, GAP_Y, LAYER_CONTENT_PADDING, LAYER_HEADER_HEIGHT, MARGIN,
};
use dbx_gpui::diagram::model::DiagramPosition;
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/diagram-parity.json");
const EPS: f64 = 1e-9;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture is JSON")
}

fn array(value: &Value) -> &Vec<Value> {
    value.as_array().expect("array")
}

fn num(value: &Value) -> f64 {
    value.as_f64().expect("number")
}

fn point(value: &Value) -> Point {
    Point::new(num(&value["x"]), num(&value["y"]))
}

fn points(value: &Value) -> Vec<Point> {
    array(value).iter().map(point).collect()
}

fn side(name: &str) -> HandleSide {
    match name.trim_end_matches("-target") {
        "left" => HandleSide::Left,
        "right" => HandleSide::Right,
        "top" => HandleSide::Top,
        "bottom" => HandleSide::Bottom,
        other => panic!("side {other}"),
    }
}

fn obstacle(value: &Value) -> ObstacleRect {
    ObstacleRect {
        id: value["id"].as_str().expect("id").to_string(),
        x: num(&value["x"]),
        y: num(&value["y"]),
        width: num(&value["width"]),
        height: num(&value["height"]),
        kind: if value["kind"] == "layer" { ObstacleKind::Layer } else { ObstacleKind::Table },
        table_names: value
            .get("tableNames")
            .map_or_else(Vec::new, |v| array(v).iter().map(|n| n.as_str().expect("name").to_string()).collect()),
    }
}

fn assert_points(actual: &[Point], expected: &[Point], what: &str) {
    assert_eq!(actual.len(), expected.len(), "{what}: length, got {actual:?} want {expected:?}");
    for (a, e) in actual.iter().zip(expected) {
        assert!((a.x - e.x).abs() < EPS && (a.y - e.y).abs() < EPS, "{what}: {actual:?} vs {expected:?}");
    }
}

fn assert_optional_points(actual: Option<Vec<Point>>, expected: &Value, what: &str) {
    match (actual, expected) {
        (None, Value::Null) => {}
        (Some(actual), Value::Array(_)) => assert_points(&actual, &points(expected), what),
        (actual, expected) => panic!("{what}: got {actual:?}, want {expected}"),
    }
}

fn p(x: f64, y: f64) -> Point {
    Point::new(x, y)
}

fn table_rect(id: &str, x: f64, y: f64, height: f64) -> ObstacleRect {
    ObstacleRect {
        id: id.to_string(),
        x,
        y,
        width: CARD_WIDTH,
        height,
        kind: ObstacleKind::Table,
        table_names: Vec::new(),
    }
}

#[test]
fn constants_replay_fixture() {
    let fixture = fixture();
    let constants = &fixture["constants"];
    let values = &constants["values"];
    for (name, ours) in [
        ("CARD_WIDTH", CARD_WIDTH),
        ("CARD_HEADER_HEIGHT", CARD_HEADER_HEIGHT),
        ("COLUMN_ROW_HEIGHT", COLUMN_ROW_HEIGHT),
        ("CARD_BOTTOM_PADDING", CARD_BOTTOM_PADDING),
        ("GAP_X", GAP_X),
        ("GAP_Y", GAP_Y),
        ("MARGIN", MARGIN),
        ("EDGE_ROUTE_OFFSET", EDGE_ROUTE_OFFSET),
        ("EDGE_STROKE_IDLE", EDGE_STROKE_IDLE),
        ("EDGE_STROKE_HOVER", EDGE_STROKE_HOVER),
        ("LAYER_HEADER_HEIGHT", LAYER_HEADER_HEIGHT),
        ("LAYER_CONTENT_PADDING", LAYER_CONTENT_PADDING),
        ("EMPTY_LAYER_WIDTH", EMPTY_LAYER_WIDTH),
        ("EMPTY_LAYER_HEIGHT", EMPTY_LAYER_HEIGHT),
    ] {
        assert_eq!(num(&values[name]), ours, "{name}");
    }
    for case in array(&constants["tableCardHeight"]) {
        assert_eq!(table_card_height(case["columns"].as_u64().expect("columns") as usize), num(&case["result"]));
    }
    for case in array(&constants["columnsPerRow"]) {
        let width = case["width"].as_f64();
        assert_eq!(
            columns_per_row_for_width(width) as u64,
            case["result"].as_u64().expect("result"),
            "width {width:?}"
        );
    }
}

#[test]
fn route_cases_replay_fixture() {
    let fixture = fixture();
    let router = &fixture["router"];
    let scenes = array(&router["scenes"]);
    let cases = array(&router["cases"]);
    assert!(cases.len() >= 60, "fixture has {} route cases", cases.len());
    let mut routed = 0;
    for case in cases {
        let scene = scenes.iter().find(|s| s["name"] == case["scene"]).expect("scene");
        let obstacles: Vec<ObstacleRect> = array(&scene["obstacles"]).iter().map(obstacle).collect();
        let ids = (case["ids"][0].as_str().expect("id"), case["ids"][1].as_str().expect("id"));
        let (source_side, target_side) =
            (side(case["sourceSide"].as_str().expect("side")), side(case["targetSide"].as_str().expect("side")));
        let (source, target) = (point(&case["source"]), point(&case["target"]));
        let label = format!("{} {:?} {}->{}", case["scene"], ids, case["sourceSide"], case["targetSide"]);

        for expected in array(&case["routes"]) {
            let offset = expected["offset"].as_f64().unwrap_or(EDGE_ROUTE_OFFSET);
            let route = route_orthogonal_around_obstacles(&RouteInput {
                source,
                target,
                source_side,
                target_side,
                obstacles: &obstacles,
                endpoint_ids: ids,
                offset,
            });
            routed += usize::from(route.is_some());
            let path = route.clone().unwrap_or_else(|| vec![source, target]);
            assert_optional_points(route, &expected["route"], &format!("{label} route offset {offset}"));
            let rects = endpoint_rects_from_obstacles(&obstacles, ids, 0.);
            assert_eq!(
                path_hits_obstacles(&path, &obstacles),
                expected["hits"].as_bool().expect("hits"),
                "{label}: hits"
            );
            assert_eq!(
                path_skims_endpoints(&path, &rects, offset),
                expected["skims"].as_bool().expect("skims"),
                "{label}: skims"
            );
            assert_eq!(
                path_skims_endpoints(&path, &rects, 10.),
                expected["skimsShort"].as_bool().expect("skims"),
                "{label}: skims short"
            );
        }

        for variant in array(&case["stored"]) {
            let name = variant["name"].as_str().expect("name");
            let stored = (!variant["stored"].is_null()).then(|| points(&variant["stored"]));
            if let Some(stored) = &stored {
                assert_optional_points(
                    align_waypoints_to_endpoints(stored, source, target, Some((&obstacles, ids))),
                    &variant["aligned"],
                    &format!("{label} align {name}"),
                );
                assert_optional_points(
                    align_waypoints_to_endpoints(stored, source, target, None),
                    &variant["alignedBare"],
                    &format!("{label} align bare {name}"),
                );
            }
            let edge = route_edge(source, target, source_side, target_side, stored.as_deref(), &obstacles, ids);
            assert_points(&edge, &points(&variant["routeEdge"]), &format!("{label} route_edge {name}"));
        }
    }
    assert!(routed >= 20, "the corridor list found a route in only {routed} runs");
}

#[test]
fn pick_handles_cases() {
    let fixture = fixture();
    for case in array(&fixture["router"]["pickHandles"]) {
        let pos = |v: &Value| (!v.is_null()).then(|| DiagramPosition { x: num(&v["x"]), y: num(&v["y"]) });
        let actual = pick_handles(
            pos(&case["source"]),
            pos(&case["target"]),
            num(&case["sourceHeight"]),
            num(&case["targetHeight"]),
        );
        let expected = (
            side(case["sourceHandle"].as_str().expect("handle")),
            side(case["targetHandle"].as_str().expect("handle")),
        );
        assert_eq!(actual, expected, "{case}");
    }
    let at = |x, y| Some(DiagramPosition { x, y });
    // |dx| >= |dy| goes horizontal, ties included; equal-size cards 200 apart on both axes tie.
    assert_eq!(pick_handles(at(0., 0.), at(200., 200.), 360., 360.), (HandleSide::Right, HandleSide::Left));
    assert_eq!(pick_handles(at(0., 0.), at(-200., 200.), 360., 360.), (HandleSide::Left, HandleSide::Right));
    assert_eq!(pick_handles(at(0., 0.), at(199., 200.), 360., 360.), (HandleSide::Bottom, HandleSide::Top));
    assert_eq!(pick_handles(at(0., 0.), at(199., -200.), 360., 360.), (HandleSide::Top, HandleSide::Bottom));
    assert_eq!(pick_handles(None, at(1., 1.), 120., 120.), (HandleSide::Right, HandleSide::Left));
}

#[test]
fn waypoint_polyline_and_svg_helpers_replay_fixture() {
    let fixture = fixture();
    let router = &fixture["router"];
    for case in array(&router["handlesFromWaypoints"]) {
        let actual = handles_from_waypoints(&points(&case["points"]));
        let expected = (!case["result"].is_null()).then(|| {
            (
                side(case["result"]["sourceHandle"].as_str().expect("h")),
                side(case["result"]["targetHandle"].as_str().expect("h")),
            )
        });
        assert_eq!(actual, expected, "{case}");
    }
    for case in array(&router["pointAlong"]) {
        let actual = point_along_polyline(&points(&case["points"]), num(&case["t"]));
        let expected = point(&case["result"]);
        assert!((actual.x - expected.x).abs() < EPS && (actual.y - expected.y).abs() < EPS * 1e3, "{case}: {actual:?}");
    }
    for case in array(&router["polylineLength"]) {
        let (actual, expected) = (polyline_length(&points(&case["points"])), num(&case["result"]));
        assert!((actual - expected).abs() <= EPS * expected.abs().max(1.), "{case}: {actual}");
    }
    for case in array(&router["svgPath"]) {
        assert_eq!(points_to_svg_path(&points(&case["points"])), case["result"].as_str().expect("path"), "{case}");
    }
    for case in array(&router["exportPolyline"]) {
        let pos = |v: &Value| DiagramPosition { x: num(&v["x"]), y: num(&v["y"]) };
        let polyline = export_polyline(
            pos(&case["sourcePos"]),
            pos(&case["targetPos"]),
            num(&case["sourceHeight"]),
            num(&case["targetHeight"]),
        );
        assert_points(&polyline, &points(&case["polyline"]), "export polyline");
        assert_eq!(points_to_svg_path(&polyline), case["path"].as_str().expect("path"));
    }
}

#[test]
fn align_rejects_diagonal_and_obstacle_paths() {
    let (s, t) = (p(360., 100.), p(480., 100.));
    // A lone interior bend is joined to both handles with elbows, so it aligns.
    assert!(align_waypoints_to_endpoints(&[s, p(400., 160.), t], s, t, None).is_some());
    // Two interior bends that run diagonally to each other cannot be made orthogonal.
    assert!(align_waypoints_to_endpoints(&[s, p(400., 100.), p(440., 160.), t], s, t, None).is_none());
    // Fewer than two waypoints are unusable.
    assert!(align_waypoints_to_endpoints(&[s], s, t, None).is_none());
    // A straight pair aligns to the handles.
    assert_eq!(align_waypoints_to_endpoints(&[s, t], s, t, None), Some(vec![s, t]));

    // A blocker (inflated by 4) across the corridor rejects the path; the same path without obstacles is fine.
    let (s, t) = (p(360., 100.), p(1000., 100.));
    let blocker = table_rect("C", 500., 60., 100.);
    let obstacles = [table_rect("A", 0., 0., 200.), blocker, table_rect("B", 1000., 0., 200.)];
    assert!(align_waypoints_to_endpoints(&[s, t], s, t, Some((&obstacles, ("A", "B")))).is_none());
    assert!(align_waypoints_to_endpoints(&[s, t], s, t, None).is_some());
    // An empty obstacle list is the same as none (`options.obstacles?.length`).
    assert!(align_waypoints_to_endpoints(&[s, t], s, t, Some((&[], ("A", "B")))).is_some());
}

#[test]
fn live_route_preferred_only_when_85_percent_shorter() {
    // Two tables 120 apart; the live route detours through the gap (36 + 36 + 48 + 36 + 36 = 192).
    let obstacles = [table_rect("A", 0., 0., 200.), table_rect("B", 480., 0., 200.)];
    let (s, t) = (p(360., 100.), p(480., 100.));
    let ids = ("A", "B");
    let live = route_orthogonal_around_obstacles(&RouteInput {
        source: s,
        target: t,
        source_side: HandleSide::Right,
        target_side: HandleSide::Left,
        obstacles: &obstacles,
        endpoint_ids: ids,
        offset: EDGE_ROUTE_OFFSET,
    })
    .expect("live route");
    assert!((polyline_length(&live) - 192.).abs() < EPS, "{live:?}");

    // A stored path 240 long: 192 <= 240 * 0.85 = 204, so the live route wins.
    let long = [s, p(390., 100.), p(390., 160.), p(450., 160.), p(450., 100.), t];
    let aligned = align_waypoints_to_endpoints(&long, s, t, Some((&obstacles, ids))).expect("stored aligns");
    assert!((polyline_length(&aligned) - 240.).abs() < EPS);
    assert_eq!(route_edge(s, t, HandleSide::Right, HandleSide::Left, Some(&long), &obstacles, ids), live);

    // A stored path 200 long: 192 > 200 * 0.85 = 170, so the stored path is kept.
    let near = [s, p(390., 100.), p(390., 140.), p(450., 140.), p(450., 100.), t];
    let aligned = align_waypoints_to_endpoints(&near, s, t, Some((&obstacles, ids))).expect("stored aligns");
    assert!((polyline_length(&aligned) - 200.).abs() < EPS);
    assert_eq!(route_edge(s, t, HandleSide::Right, HandleSide::Left, Some(&near), &obstacles, ids), aligned);

    // Without stored waypoints the live route is used, with its ends snapped to the handles.
    assert_eq!(route_edge(s, t, HandleSide::Right, HandleSide::Left, None, &obstacles, ids), live);
    // Stored waypoints that skim an endpoint (a straight 120 px segment along both cards) are dropped.
    assert_eq!(route_edge(s, t, HandleSide::Right, HandleSide::Left, Some(&[s, t]), &obstacles, ids), live);
}

#[test]
fn fallback_is_three_point_elbow_when_no_route() {
    // The target sits inside a wall of blockers on every corridor: nothing routes, the elbow is returned.
    let s = p(0., 0.);
    let t = p(10., 4.);
    let wall = [
        ObstacleRect {
            id: "W".into(),
            x: -2000.,
            y: -2000.,
            width: 4000.,
            height: 4000.,
            kind: ObstacleKind::Layer,
            table_names: vec!["other".into()],
        },
        table_rect("A", -360., -50., 100.),
        table_rect("B", 10., -50., 100.),
    ];
    assert!(route_orthogonal_around_obstacles(&RouteInput {
        source: s,
        target: t,
        source_side: HandleSide::Right,
        target_side: HandleSide::Left,
        obstacles: &wall,
        endpoint_ids: ("A", "B"),
        offset: EDGE_ROUTE_OFFSET
    })
    .is_none());
    // |dx| = 10 >= |dy| = 4: the corner is (target.x, source.y).
    assert_eq!(route_edge(s, t, HandleSide::Right, HandleSide::Left, None, &wall, ("A", "B")), vec![s, p(10., 0.), t]);
    // |dx| < |dy|: the corner is (source.x, target.y).
    let t = p(4., 10.);
    assert_eq!(route_edge(s, t, HandleSide::Bottom, HandleSide::Top, None, &wall, ("A", "B")), vec![s, p(0., 10.), t]);
}

#[test]
fn point_along_polyline_clamps() {
    let line = [p(0., 0.), p(100., 0.), p(100., 100.)];
    assert_eq!(point_along_polyline(&line, -3.), p(0., 0.));
    assert_eq!(point_along_polyline(&line, 0.), p(0., 0.));
    assert_eq!(point_along_polyline(&line, 0.5), p(100., 0.));
    assert_eq!(point_along_polyline(&line, 1.), p(100., 100.));
    assert_eq!(point_along_polyline(&line, 7.), p(100., 100.));
    assert_eq!(point_along_polyline(&[], 0.5), p(0., 0.));
    assert_eq!(point_along_polyline(&[p(3., 4.)], 0.5), p(3., 4.));
    // Zero total length returns the first point.
    assert_eq!(point_along_polyline(&[p(2., 2.), p(2., 2.)], 0.7), p(2., 2.));
}

#[test]
fn handle_anchor_is_the_border_midpoint() {
    let pos = DiagramPosition { x: 40., y: 60. };
    assert_eq!(handle_anchor(pos, HandleSide::Right, 360., 100.), p(400., 110.));
    assert_eq!(handle_anchor(pos, HandleSide::Left, 360., 100.), p(40., 110.));
    assert_eq!(handle_anchor(pos, HandleSide::Top, 360., 100.), p(220., 60.));
    assert_eq!(handle_anchor(pos, HandleSide::Bottom, 360., 100.), p(220., 160.));
}
