//! Card geometry and edge routing for the ER diagram (plan P4.5 Task 2). Pure, f64.
//!
//! Mirrors `lib/diagram/diagram-constants.ts` (DC), `edge-obstacle-router.ts` (EOR), `RelationshipEdge.vue:12-95` (RE),
//! `vue-flow-adapter.ts` `pickHandles` (VFA:76-93) and `diagramSvgExport.ts:94-110` (DSE). Scene units are design px at zoom 1.

use super::model::DiagramPosition;
use crate::grid::edit::coercion::js_number_string;

pub const CARD_WIDTH: f64 = 360.;
pub const CARD_HEADER_HEIGHT: f64 = 44.;
pub const COLUMN_ROW_HEIGHT: f64 = 24.;
pub const CARD_BOTTOM_PADDING: f64 = 12.;
pub const GAP_X: f64 = 80.;
pub const GAP_Y: f64 = 60.;
pub const MARGIN: f64 = 40.;
pub const EDGE_ROUTE_OFFSET: f64 = 36.;
pub const EDGE_STROKE_IDLE: f64 = 1.6;
pub const EDGE_STROKE_HOVER: f64 = 3.5;
pub const LAYER_HEADER_HEIGHT: f64 = 40.;
pub const LAYER_CONTENT_PADDING: f64 = 20.;
pub const EMPTY_LAYER_WIDTH: f64 = 240.;
pub const EMPTY_LAYER_HEIGHT: f64 = LAYER_HEADER_HEIGHT + LAYER_CONTENT_PADDING;

/// `AXIS_EPS` (EOR:28).
const AXIS_EPS: f64 = 0.5;
/// `LIVE_ROUTE_LENGTH_RATIO` (RE:12).
const LIVE_ROUTE_LENGTH_RATIO: f64 = 0.85;
/// The card height `pickHandles` assumes when the caller has none (VFA:76).
pub const DEFAULT_PICK_HEIGHT: f64 = 120.;

/// `tableCardHeight` (DC:42).
pub fn table_card_height(column_count: usize) -> f64 {
    CARD_HEADER_HEIGHT + column_count as f64 * COLUMN_ROW_HEIGHT + CARD_BOTTOM_PADDING
}

/// The height `TableNode.vue` really renders (TN:62-79): a 1 px border top and bottom around the `h-11`
/// header and `h-6` rows, so `46 + 24n`. `table_card_height` is Vue's layout estimate; vue-flow measures
/// the DOM, so edge anchors, the fit bounds and the card box use this one.
pub fn table_card_dom_height(column_count: usize) -> f64 {
    2. + CARD_HEADER_HEIGHT + column_count as f64 * COLUMN_ROW_HEIGHT
}

/// `columnsPerRowForWidth` (DC:47): at least 1, 6 when the width is missing, NaN or not positive.
pub fn columns_per_row_for_width(viewport_width: Option<f64>) -> usize {
    let Some(width) = viewport_width.filter(|w| !w.is_nan() && *w > 0.) else { return 6 };
    let cols = ((width - MARGIN * 2.) / (CARD_WIDTH + GAP_X)).floor();
    if cols < 1. {
        1
    } else {
        cols as usize
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleSide {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ObstacleKind {
    Table,
    Layer,
}

/// `ObstacleRect` (EOR:6). `table_names` is only read for layers.
#[derive(Clone, Debug, PartialEq)]
pub struct ObstacleRect {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub kind: ObstacleKind,
    pub table_names: Vec<String>,
}

pub struct RouteInput<'a> {
    pub source: Point,
    pub target: Point,
    pub source_side: HandleSide,
    pub target_side: HandleSide,
    pub obstacles: &'a [ObstacleRect],
    pub endpoint_ids: (&'a str, &'a str),
    pub offset: f64,
}

fn nearly_equal(a: f64, b: f64) -> bool {
    (a - b).abs() <= AXIS_EPS
}

fn inflate(rect: &ObstacleRect, pad: f64) -> ObstacleRect {
    ObstacleRect {
        x: rect.x - pad,
        y: rect.y - pad,
        width: rect.width + pad * 2.,
        height: rect.height + pad * 2.,
        ..rect.clone()
    }
}

fn segment_intersects_rect(a: Point, b: Point, rect: &ObstacleRect) -> bool {
    let (min_x, max_x) = (a.x.min(b.x), a.x.max(b.x));
    let (min_y, max_y) = (a.y.min(b.y), a.y.max(b.y));
    let rx2 = rect.x + rect.width;
    let ry2 = rect.y + rect.height;
    if max_x < rect.x || min_x > rx2 || max_y < rect.y || min_y > ry2 {
        return false;
    }
    if nearly_equal(a.x, b.x) {
        return a.x >= rect.x && a.x <= rx2 && max_y >= rect.y && min_y <= ry2;
    }
    if nearly_equal(a.y, b.y) {
        return a.y >= rect.y && a.y <= ry2 && max_x >= rect.x && min_x <= rx2;
    }
    true
}

/// `pathHitsObstacles` (EOR:66).
pub fn path_hits_obstacles(points: &[Point], obstacles: &[ObstacleRect]) -> bool {
    points.windows(2).any(|seg| obstacles.iter().any(|rect| segment_intersects_rect(seg[0], seg[1], rect)))
}

/// `relevantObstacles` (EOR:75): endpoint tables and layers holding an endpoint drop out, the rest inflate.
fn relevant_obstacles(obstacles: &[ObstacleRect], ids: (&str, &str), pad: f64) -> Vec<ObstacleRect> {
    let (src, tgt) = ids;
    obstacles
        .iter()
        .filter(|o| match o.kind {
            ObstacleKind::Table => o.id != src && o.id != tgt,
            ObstacleKind::Layer => !o.table_names.iter().any(|n| n == src || n == tgt),
        })
        .map(|o| inflate(o, pad))
        .collect()
}

/// `endpointRectsFromObstacles` (EOR:90).
pub fn endpoint_rects_from_obstacles(obstacles: &[ObstacleRect], ids: (&str, &str), pad: f64) -> Vec<ObstacleRect> {
    obstacles
        .iter()
        .filter(|o| o.kind == ObstacleKind::Table && (o.id == ids.0 || o.id == ids.1))
        .map(|o| if pad > 0. { inflate(o, pad) } else { o.clone() })
        .collect()
}

/// `stubOut` (EOR:95).
fn stub_out(p: Point, side: HandleSide, offset: f64) -> Point {
    match side {
        HandleSide::Left => Point::new(p.x - offset, p.y),
        HandleSide::Top => Point::new(p.x, p.y - offset),
        HandleSide::Bottom => Point::new(p.x, p.y + offset),
        HandleSide::Right => Point::new(p.x + offset, p.y),
    }
}

/// `stubIn` (EOR:103).
fn stub_in(p: Point, side: HandleSide, offset: f64) -> Point {
    match side {
        HandleSide::Right => Point::new(p.x + offset, p.y),
        HandleSide::Top => Point::new(p.x, p.y - offset),
        HandleSide::Bottom => Point::new(p.x, p.y + offset),
        HandleSide::Left => Point::new(p.x - offset, p.y),
    }
}

fn point_on_rect_border(p: Point, rect: &ObstacleRect) -> bool {
    let rx2 = rect.x + rect.width;
    let ry2 = rect.y + rect.height;
    let on_vertical =
        (nearly_equal(p.x, rect.x) || nearly_equal(p.x, rx2)) && p.y >= rect.y - AXIS_EPS && p.y <= ry2 + AXIS_EPS;
    let on_horizontal =
        (nearly_equal(p.y, rect.y) || nearly_equal(p.y, ry2)) && p.x >= rect.x - AXIS_EPS && p.x <= rx2 + AXIS_EPS;
    on_vertical || on_horizontal
}

/// `pathSkimsEndpoints` (EOR:122).
pub fn path_skims_endpoints(points: &[Point], endpoint_rects: &[ObstacleRect], stub_len: f64) -> bool {
    if endpoint_rects.is_empty() || points.len() < 2 {
        return false;
    }
    for seg in points.windows(2) {
        let (a, b) = (seg[0], seg[1]);
        let seg_len = (b.x - a.x).hypot(b.y - a.y);
        for rect in endpoint_rects {
            if !segment_intersects_rect(a, b, rect) {
                continue;
            }
            let stub_ok =
                seg_len <= stub_len + AXIS_EPS && (point_on_rect_border(a, rect) || point_on_rect_border(b, rect));
            if stub_ok {
                continue;
            }
            return true;
        }
    }
    false
}

/// `polylineLength` (EOR:183).
pub fn polyline_length(points: &[Point]) -> f64 {
    points.windows(2).map(|seg| (seg[1].x - seg[0].x).hypot(seg[1].y - seg[0].y)).sum()
}

/// `dedupePoints` (EOR:191).
fn dedupe_points(points: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for p in points {
        match out.last() {
            Some(last) if nearly_equal(last.x, p.x) && nearly_equal(last.y, p.y) => {}
            _ => out.push(*p),
        }
    }
    out
}

/// `collapseColinearPoints` (EOR:203).
fn collapse_colinear_points(points: &[Point]) -> Vec<Point> {
    if points.len() <= 2 {
        return points.to_vec();
    }
    let mut out = vec![points[0]];
    for i in 1..points.len() - 1 {
        let prev = *out.last().expect("seeded");
        let cur = points[i];
        let next = points[i + 1];
        let colinear_h = nearly_equal(prev.y, cur.y) && nearly_equal(cur.y, next.y);
        let colinear_v = nearly_equal(prev.x, cur.x) && nearly_equal(cur.x, next.x);
        if colinear_h || colinear_v {
            continue;
        }
        out.push(cur);
    }
    out.push(points[points.len() - 1]);
    dedupe_points(&out)
}

/// `routeOrthogonalAroundObstacles` (EOR:142): the shortest of twelve stubbed corridors that clears every
/// non-endpoint obstacle (inflated by 6) and does not skim the endpoint tables.
pub fn route_orthogonal_around_obstacles(input: &RouteInput) -> Option<Vec<Point>> {
    let offset = input.offset;
    let obstacles = relevant_obstacles(input.obstacles, input.endpoint_ids, 6.);
    let endpoints = endpoint_rects_from_obstacles(input.obstacles, input.endpoint_ids, 0.);
    let (s, t) = (input.source, input.target);
    let so = stub_out(s, input.source_side, offset);
    let si = stub_in(t, input.target_side, offset);
    let p = Point::new;

    let min_y = so.y.min(si.y);
    let max_y = so.y.max(si.y);
    let min_x = so.x.min(si.x);
    let max_x = so.x.max(si.x);
    let corridors: [Vec<Point>; 12] = [
        vec![so, p(si.x, so.y), si],
        vec![so, p(so.x, si.y), si],
        vec![so, p(so.x + offset, so.y), p(so.x + offset, si.y), si],
        vec![so, p(so.x - offset, so.y), p(so.x - offset, si.y), si],
        vec![so, p(so.x, so.y + offset), p(si.x, so.y + offset), si],
        vec![so, p(so.x, so.y - offset), p(si.x, so.y - offset), si],
        vec![so, p(si.x + offset, so.y), p(si.x + offset, si.y), si],
        vec![so, p(si.x - offset, so.y), p(si.x - offset, si.y), si],
        vec![so, p(so.x, min_y - offset), p(si.x, min_y - offset), si],
        vec![so, p(so.x, max_y + offset), p(si.x, max_y + offset), si],
        vec![so, p(min_x - offset, so.y), p(min_x - offset, si.y), si],
        vec![so, p(max_x + offset, so.y), p(max_x + offset, si.y), si],
    ];

    let mut best: Option<Vec<Point>> = None;
    let mut best_len = f64::INFINITY;
    for corridor in &corridors {
        let mut raw = Vec::with_capacity(corridor.len() + 2);
        raw.push(s);
        raw.extend_from_slice(corridor);
        raw.push(t);
        let cleaned = collapse_colinear_points(&dedupe_points(&raw));
        if cleaned.len() < 2 {
            continue;
        }
        if path_hits_obstacles(&cleaned, &obstacles) {
            continue;
        }
        if path_skims_endpoints(&cleaned, &endpoints, offset) {
            continue;
        }
        let len = polyline_length(&cleaned);
        if len < best_len {
            best_len = len;
            best = Some(cleaned);
        }
    }
    best
}

fn is_orthogonal_polyline(points: &[Point]) -> bool {
    points.windows(2).all(|seg| nearly_equal(seg[0].x, seg[1].x) || nearly_equal(seg[0].y, seg[1].y))
}

/// `orthogonalConnect` (EOR:229): an elbow from `a` to `b`, the shorter corner (horizontal first on a tie).
fn orthogonal_connect(a: Point, b: Point) -> Vec<Point> {
    if nearly_equal(a.x, b.x) || nearly_equal(a.y, b.y) {
        return vec![a, b];
    }
    let via_h = [a, Point::new(b.x, a.y), b];
    let via_v = [a, Point::new(a.x, b.y), b];
    if polyline_length(&via_h) <= polyline_length(&via_v) {
        via_h.to_vec()
    } else {
        via_v.to_vec()
    }
}

/// `handlesFromWaypoints` (EOR:240): the source and target card sides the waypoints leave and enter by.
pub fn handles_from_waypoints(waypoints: &[Point]) -> Option<(HandleSide, HandleSide)> {
    if waypoints.len() < 2 {
        return None;
    }
    let (a, b) = (waypoints[0], waypoints[1]);
    let (c, d) = (waypoints[waypoints.len() - 2], waypoints[waypoints.len() - 1]);
    let (out_dx, out_dy) = (b.x - a.x, b.y - a.y);
    let source = if out_dx.abs() >= out_dy.abs() {
        if out_dx >= 0. {
            HandleSide::Right
        } else {
            HandleSide::Left
        }
    } else if out_dy >= 0. {
        HandleSide::Bottom
    } else {
        HandleSide::Top
    };
    let (in_dx, in_dy) = (d.x - c.x, d.y - c.y);
    // Arriving with +dx means coming from the left, so it enters the target's left side.
    let target = if in_dx.abs() >= in_dy.abs() {
        if in_dx >= 0. {
            HandleSide::Left
        } else {
            HandleSide::Right
        }
    } else if in_dy >= 0. {
        HandleSide::Top
    } else {
        HandleSide::Bottom
    };
    Some((source, target))
}

/// `alignWaypointsToEndpoints` (EOR:279). `obstacles` is only used when the slice is non-empty (as `options.obstacles?.length`).
pub fn align_waypoints_to_endpoints(
    waypoints: &[Point],
    source: Point,
    target: Point,
    obstacles: Option<(&[ObstacleRect], (&str, &str))>,
) -> Option<Vec<Point>> {
    if waypoints.len() < 2 {
        return None;
    }
    let interior = &waypoints[1..waypoints.len() - 1];
    let merged = if interior.is_empty() {
        dedupe_points(&orthogonal_connect(source, target))
    } else {
        let head = orthogonal_connect(source, interior[0]);
        let tail = orthogonal_connect(interior[interior.len() - 1], target);
        let mut all: Vec<Point> = head[..head.len() - 1].to_vec();
        all.extend_from_slice(interior);
        all.extend_from_slice(&tail[1..]);
        dedupe_points(&all)
    };
    if merged.len() < 2 || !is_orthogonal_polyline(&merged) {
        return None;
    }
    let cleaned = collapse_colinear_points(&merged);
    if let Some((obstacles, ids)) = obstacles.filter(|(list, _)| !list.is_empty()) {
        if path_hits_obstacles(&cleaned, &relevant_obstacles(obstacles, ids, 4.)) {
            return None;
        }
        if path_skims_endpoints(&cleaned, &endpoint_rects_from_obstacles(obstacles, ids, 0.), EDGE_ROUTE_OFFSET) {
            return None;
        }
    }
    Some(cleaned)
}

/// `pickHandles` (VFA:76): left/right when the horizontal centre distance is at least the vertical one
/// (ties go horizontal), else top/bottom. Missing positions give right -> left. Returns (source side, target side).
pub fn pick_handles(
    source_pos: Option<DiagramPosition>,
    target_pos: Option<DiagramPosition>,
    source_height: f64,
    target_height: f64,
) -> (HandleSide, HandleSide) {
    let (Some(s), Some(t)) = (source_pos, target_pos) else { return (HandleSide::Right, HandleSide::Left) };
    let dx = (t.x + CARD_WIDTH / 2.) - (s.x + CARD_WIDTH / 2.);
    let dy = (t.y + target_height / 2.) - (s.y + source_height / 2.);
    if dx.abs() >= dy.abs() {
        if dx >= 0. {
            (HandleSide::Right, HandleSide::Left)
        } else {
            (HandleSide::Left, HandleSide::Right)
        }
    } else if dy >= 0. {
        (HandleSide::Bottom, HandleSide::Top)
    } else {
        (HandleSide::Top, HandleSide::Bottom)
    }
}

/// `handleAnchor` (DSE:94): the midpoint of the card border on `side`.
pub fn handle_anchor(pos: DiagramPosition, side: HandleSide, width: f64, height: f64) -> Point {
    let cx = pos.x + width / 2.;
    let cy = pos.y + height / 2.;
    match side {
        HandleSide::Right => Point::new(pos.x + width, cy),
        HandleSide::Left => Point::new(pos.x, cy),
        HandleSide::Bottom => Point::new(cx, pos.y + height),
        HandleSide::Top => Point::new(cx, pos.y),
    }
}

/// `pointsToSvgPath` (EOR:319): `M x,y L x,y ...` with JS number text.
pub fn points_to_svg_path(points: &[Point]) -> String {
    points
        .iter()
        .enumerate()
        .map(|(i, p)| format!("{}{},{}", if i == 0 { "M" } else { "L" }, js_number_string(p.x), js_number_string(p.y)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `pointAlongPolyline` (EOR:328): the point at arc-length fraction `t`, clamped to 0..=1.
pub fn point_along_polyline(points: &[Point], t: f64) -> Point {
    match points {
        [] => return Point::default(),
        [only] => return *only,
        _ => {}
    }
    let clamped = t.max(0.).min(1.);
    let segs: Vec<f64> = points.windows(2).map(|seg| (seg[1].x - seg[0].x).hypot(seg[1].y - seg[0].y)).collect();
    let total: f64 = segs.iter().sum();
    if total == 0. {
        return points[0];
    }
    let mut remain = total * clamped;
    for (i, seg) in segs.iter().enumerate() {
        if remain <= *seg {
            let ratio = if *seg == 0. { 0. } else { remain / seg };
            return Point::new(
                points[i].x + (points[i + 1].x - points[i].x) * ratio,
                points[i].y + (points[i + 1].y - points[i].y) * ratio,
            );
        }
        remain -= seg;
    }
    points[points.len() - 1]
}

/// The 3-point elbow (DSE:104-110, `orthogonalPointsBetweenTables`'s last two lines): the corner is on
/// the longer axis. It is the export's polyline and the canvas fallback when nothing routes (R12).
pub fn elbow(source: Point, target: Point) -> Vec<Point> {
    let mid = if (source.x - target.x).abs() >= (source.y - target.y).abs() {
        Point::new(target.x, source.y)
    } else {
        Point::new(source.x, target.y)
    };
    vec![source, mid, target]
}

/// `snapRoutedToHandles` (RE:27): the first and last point become the live handle anchors.
fn snap_routed_to_handles(mut points: Vec<Point>, source: Point, target: Point) -> Vec<Point> {
    if points.len() < 2 {
        return points;
    }
    let last = points.len() - 1;
    points[0] = source;
    points[last] = target;
    points
}

/// `RelationshipEdge.vue:35-104` `buildRoutedPoints` plus the fallback (R12): the stored waypoints, aligned to the
/// handles, against the live obstacle route (the live route wins only when at most 85% of the aligned length);
/// with neither, the 3-point elbow. `stored` is `None` or empty until P4.6 auto layout writes waypoints.
pub fn route_edge(
    source: Point,
    target: Point,
    source_side: HandleSide,
    target_side: HandleSide,
    stored: Option<&[Point]>,
    obstacles: &[ObstacleRect],
    ids: (&str, &str),
) -> Vec<Point> {
    let endpoint_rects = endpoint_rects_from_obstacles(obstacles, ids, 0.);
    let live = route_orthogonal_around_obstacles(&RouteInput {
        source,
        target,
        source_side,
        target_side,
        obstacles,
        endpoint_ids: ids,
        offset: EDGE_ROUTE_OFFSET,
    })
    .filter(|points| !points.is_empty());

    let mut aligned = stored
        .filter(|points| !points.is_empty())
        .and_then(|points| align_waypoints_to_endpoints(points, source, target, Some((obstacles, ids))))
        .filter(|points| !points.is_empty());
    if aligned.as_deref().is_some_and(|points| path_skims_endpoints(points, &endpoint_rects, EDGE_ROUTE_OFFSET)) {
        aligned = None;
    }

    match (aligned, live) {
        (Some(aligned), Some(live)) => {
            let aligned_len = polyline_length(&aligned);
            let live_len = polyline_length(&live);
            if aligned_len > 0. && live_len <= aligned_len * LIVE_ROUTE_LENGTH_RATIO {
                snap_routed_to_handles(live, source, target)
            } else {
                snap_routed_to_handles(aligned, source, target)
            }
        }
        (Some(aligned), None) => snap_routed_to_handles(aligned, source, target),
        (None, Some(live)) => snap_routed_to_handles(live, source, target),
        (None, None) => elbow(source, target),
    }
}

/// `orthogonalPointsBetweenTables` (DSE:104): the export's polyline between two cards when no waypoints are
/// stored. Stored waypoints (`buildTableRelationshipPolylines`, DSE:137) are the caller's to prefer.
pub fn export_polyline(
    source_pos: DiagramPosition,
    target_pos: DiagramPosition,
    source_height: f64,
    target_height: f64,
) -> Vec<Point> {
    let (source_side, target_side) = pick_handles(Some(source_pos), Some(target_pos), source_height, target_height);
    let s = handle_anchor(source_pos, source_side, CARD_WIDTH, source_height);
    let t = handle_anchor(target_pos, target_side, CARD_WIDTH, target_height);
    elbow(s, t)
}
