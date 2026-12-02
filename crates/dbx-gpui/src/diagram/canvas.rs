//! The ER diagram canvas host (`DiagramCanvas`) on `widgets::canvas` (plan P4.5 Task 4): table cards
//! (`TableNode.vue`, "TN"), relationship edges (`RelationshipEdge.vue`, "RE") and layer boxes
//! (`LayerNode.vue`, "LN"), with card and layer drags, selection and edge hover.
//!
//! Geometry is never computed while painting. [`DiagramCanvas::set_scene`] routes every edge once, and a
//! drag re-routes only the edges of the tables it moves; the paint closures capture `Rc`s of the result.
//! Pure geometry is f64 (`diagram::geometry`); it becomes the canvas's f32 only here, at the boundary.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::{
    div, point, prelude::*, px, AnyElement, App, BoxShadow, Context, CursorStyle, Entity, EventEmitter, FontWeight,
    MouseButton, Pixels, Point as WindowPoint, Rgba, SharedString, Styled, Subscription, WeakEntity, Window,
};

use super::geometry::{
    handle_anchor, handles_from_waypoints, pick_handles, point_along_polyline, route_edge, table_card_dom_height,
    table_card_height, HandleSide, ObstacleKind, ObstacleRect, Point, CARD_WIDTH, EDGE_ROUTE_OFFSET,
    LAYER_HEADER_HEIGHT,
};
use super::layout::{is_canvas_visible_table, is_table_canvas_visible};
use super::model::{
    Cardinality, DiagramLayer, DiagramPosition, DiagramRelationship, DiagramTable, LayerLayoutMode, RelationshipKind,
};
use super::paint::{badge_text, card_text, cardinality_label, CardText, RowIcon, COLUMN_TYPE_WIDTH};
use crate::icons::IconName;
use crate::query::result_pane::icon;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::canvas::{
    distance_to_polyline, pan_zoom_surface, window_drag, CanvasConfig, CanvasEvent, CanvasScale, GridBackground,
    PanClamp, PanZoomCanvas, ScenePoint, SceneRect, ViewPoint, WheelMode, ZoomLimits, PAN_BUTTON_MIDDLE,
};

/// vue-flow's `fitView({ padding: 0.15 })` (SDD:315) keeps `w / (1 + 0.15)` of the viewport:
/// `parsePadding` is `floor((w - w / (1 + p)) / 2)` per side (`vue-flow-core.mjs` `getTransformForBounds`).
/// The canvas keeps `1 - 2 * fit_padding`, so the equivalent fraction is `(1 - 1 / 1.15) / 2` (the
/// per-side `floor` is at most 1 px and is not replicated).
pub const ER_FIT_PADDING: f32 = (1. - 1. / 1.15) / 2.;

/// The ER dialog's zoom range: vue-flow's `0.05..2`, fit max 2 (SDD:2157-2159, :315; R5), fit padding
/// [`ER_FIT_PADDING`]. `step` is 0: the zoom buttons multiply (`ZOOM_BUTTON_FACTOR`), and d3-zoom keeps
/// the fraction.
pub const ER_ZOOM: ZoomLimits =
    ZoomLimits { min: 0.05, max: 2.0, step: 0.0, fit_max: 2.0, fit_padding: ER_FIT_PADDING, round_decimals: None };
/// `@vue-flow/core` `useViewportHelper` `zoomIn` / `zoomOut`: `x1.2` and `/1.2`.
pub const ZOOM_BUTTON_FACTOR: f32 = 1.2;
/// d3-zoom's `2^(-deltaY * 0.002)` (`wheelDelta`, vue-flow `wheelDelta` in `vue-flow-core.mjs`) as the
/// canvas's `exp(-delta_y * rate)`.
pub const WHEEL_ZOOM_RATE: f32 = 0.002 * std::f32::consts::LN_2;
/// `:interaction-width="28"` (RE:157): an edge is picked within 14 scene px.
pub const EDGE_PICK_DISTANCE: f32 = 14.;
/// `getLayerColor`'s fallback (layer-store.ts:47).
const DEFAULT_LAYER_COLOR: &str = "#9ca3af";
/// `layer.width || 240`, `layer.height || 52` (VFA:157-158).
const LAYER_DEFAULT_WIDTH: f32 = 240.;
const LAYER_DEFAULT_HEIGHT: f32 = 52.;
/// `border-2` of a layer box.
const LAYER_BORDER: f32 = 2.;
/// `RE:7` `HOVER_BLUE`.
const HOVER_BLUE: u32 = 0x2563eb;
/// Cardinality badges sit at these arc-length fractions (RE:15-16).
const SOURCE_BADGE_T: f64 = 0.18;
const TARGET_BADGE_T: f64 = 0.82;
/// A badge is at least `min-w-[1.1rem]` wide (RE:166) and 16 px tall (10 px text with `leading-none`,
/// `py-0.5`, 1 px border).
const BADGE_MIN_WIDTH: f32 = 17.6;
const BADGE_HEIGHT: f32 = 16.;
const BADGE_TEXT_SIZE: f32 = 10.;
/// `px-1` plus the 1 px border on each side.
const BADGE_CHROME_WIDTH: f32 = 2. * (4. + 1.);

/// The width of a badge whose text is `text_width` wide: `min-w-[1.1rem]` or the text plus its chrome.
pub(super) fn badge_width(text_width: f32) -> f32 {
    BADGE_MIN_WIDTH.max(text_width + BADGE_CHROME_WIDTH)
}

/// The canvas configuration of the ER dialog: vue-flow's defaults (`panOnDrag`, `zoomOnScroll`,
/// `zoomOnPinch`, `Background` dots every 20 px) and Space as the pan key (SDD:1955-1996, :2160).
///
/// `pan_any_button` is false and `pan_buttons` is the middle button: with `panOnDrag === true`
/// vue-flow's d3 filter lets the left and middle buttons pan and not the right one (`buttonAllowed`).
pub fn er_canvas_config() -> CanvasConfig {
    CanvasConfig {
        limits: ER_ZOOM,
        clamp: PanClamp::Free,
        wheel: WheelMode::Zoom,
        pinch_zoom: true,
        background_drag_pans: true,
        space_drag_pans: true,
        pan_any_button: false,
        pan_buttons: PAN_BUTTON_MIDDLE,
        wheel_zoom_rate: WHEEL_ZOOM_RATE,
        grid: GridBackground::Dots { spacing: 20. },
    }
}

/// What is highlighted (R4: nothing opens an inspector).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Selection {
    #[default]
    None,
    Table(String),
    Edge(String),
    Layer(String),
}

/// Everything the canvas draws. `positions` are absolute scene positions keyed by table id (with the
/// bare table name as the fallback key, as Vue reads them), `stored_waypoints` by relationship id.
#[derive(Clone, Debug, Default)]
pub struct DiagramScene {
    pub tables: Vec<DiagramTable>,
    pub positions: BTreeMap<String, DiagramPosition>,
    pub layers: Vec<DiagramLayer>,
    pub relationships: Vec<DiagramRelationship>,
    pub multi_schema: bool,
    pub stored_waypoints: BTreeMap<String, Vec<Point>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DiagramCanvasEvent {
    /// The first movement of a card drag (Vue's `node-drag-start`).
    TableDragStarted,
    /// A card was released after moving; `top_left` is its absolute scene position.
    TableDropped {
        id: String,
        top_left: DiagramPosition,
    },
    LayerDragStarted,
    /// A layer was released after moving; its position and its members' are in [`DiagramCanvas::scene`].
    LayerDropped {
        id: String,
    },
    SelectionChanged(Selection),
    ViewportChanged,
}

/// One edge, routed (`RE:35-104`) and with its badge anchors (`RE:19-20`).
#[derive(Clone, Debug, PartialEq)]
pub struct EdgeGeometry {
    pub id: String,
    pub source: String,
    pub target: String,
    pub points: Vec<ScenePoint>,
    pub source_badge: ScenePoint,
    pub target_badge: ScenePoint,
    pub kind: RelationshipKind,
    pub source_cardinality: Cardinality,
    pub target_cardinality: Cardinality,
}

/// A drawn table card.
#[derive(Clone, Debug)]
struct Card {
    id: String,
    rect: SceneRect,
    pos: DiagramPosition,
    /// `tableCardHeight`: what `pickHandles` is given (VFA:107). `rect.h` is the rendered DOM height.
    height: f64,
    /// The layer colour (`#9ca3af` without a layer).
    color: Rgba,
    /// What the card says; it depends on the scene only, so it is built once per scene.
    text: Rc<CardText>,
}

/// A drawn layer: the box (`paint_below`) and its 40 px header (an item that takes presses).
#[derive(Clone, Debug, PartialEq)]
struct LayerBox {
    id: String,
    name: String,
    rect: SceneRect,
    header: SceneRect,
    color: Rgba,
    locked: bool,
}

enum Drag {
    Table {
        id: String,
        start: ScenePoint,
        origin: DiagramPosition,
        moved: bool,
    },
    Layer {
        id: String,
        start: ScenePoint,
        origin: DiagramPosition,
        members: Vec<(String, DiagramPosition)>,
        moved: bool,
    },
}

pub struct DiagramCanvas {
    canvas: Entity<PanZoomCanvas>,
    scene: DiagramScene,
    cards: Vec<Card>,
    card_index: HashMap<String, usize>,
    layer_boxes: Rc<Vec<LayerBox>>,
    obstacles: Vec<ObstacleRect>,
    obstacle_index: HashMap<String, usize>,
    /// The relationship (index into `scene.relationships`) behind each entry of `edges`.
    edge_rels: Vec<usize>,
    edges: Rc<Vec<Rc<EdgeGeometry>>>,
    /// Table id -> the entries of `edges` that start or end at it.
    edges_by_table: HashMap<String, Vec<usize>>,
    selection: Selection,
    hover: Option<String>,
    drag: Option<Drag>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DiagramCanvasEvent> for DiagramCanvas {}

/// `#rrggbb` / `#rgb`; anything else is the default layer grey.
pub(super) fn parse_hex(color: &str) -> Rgba {
    let digits = color.trim().trim_start_matches('#');
    let value = match digits.len() {
        6 => u32::from_str_radix(digits, 16).ok(),
        3 => u32::from_str_radix(digits, 16).ok().map(|v| {
            ((v & 0xf00) << 12 | (v & 0xf00) << 8)
                | ((v & 0x0f0) << 8 | (v & 0x0f0) << 4)
                | ((v & 0x00f) << 4 | (v & 0x00f))
        }),
        _ => None,
    };
    gpui_kit::rgb(value.unwrap_or(0x9ca3af))
}

fn scene_point_of(p: Point) -> ScenePoint {
    ScenePoint { x: p.x as f32, y: p.y as f32 }
}

/// Whether a segment of `points` touches `rect` (Liang-Barsky clipping), or the polyline lies inside it.
pub fn polyline_hits_rect(points: &[ScenePoint], rect: &SceneRect) -> bool {
    points.windows(2).any(|pair| {
        let (a, b) = (pair[0], pair[1]);
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let (mut t0, mut t1) = (0_f32, 1_f32);
        for (p, q) in [(-dx, a.x - rect.x), (dx, rect.right() - a.x), (-dy, a.y - rect.y), (dy, rect.bottom() - a.y)] {
            if p == 0. {
                if q < 0. {
                    return false;
                }
                continue;
            }
            let t = q / p;
            if p < 0. {
                if t > t1 {
                    return false;
                }
                t0 = t0.max(t);
            } else {
                if t < t0 {
                    return false;
                }
                t1 = t1.min(t);
            }
        }
        true
    })
}

impl DiagramCanvas {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let canvas = cx.new(|cx| PanZoomCanvas::new(er_canvas_config(), cx));
        let mut subscriptions = vec![cx.observe(&canvas, |_, _, cx| cx.notify())];
        subscriptions.push(cx.subscribe(&canvas, |this, _, event: &CanvasEvent, cx| match event {
            CanvasEvent::ViewportChanged => cx.emit(DiagramCanvasEvent::ViewportChanged),
            CanvasEvent::BackgroundPressed(at) => this.background_pressed(*at, cx),
        }));
        // Vue's Space listener is on `window` (SDD:2042): the canvas takes the focus so Space arms.
        let focus = canvas.read(cx).focus_handle().clone();
        window.focus(&focus, cx);
        Self {
            canvas,
            scene: DiagramScene::default(),
            cards: Vec::new(),
            card_index: HashMap::new(),
            layer_boxes: Rc::new(Vec::new()),
            obstacles: Vec::new(),
            obstacle_index: HashMap::new(),
            edge_rels: Vec::new(),
            edges: Rc::new(Vec::new()),
            edges_by_table: HashMap::new(),
            selection: Selection::None,
            hover: None,
            drag: None,
            _subscriptions: subscriptions,
        }
    }

    /// Replaces the scene: recomputes every edge once, the content rect (cards UNION visible layer boxes)
    /// and the hit rects, then requests a fit when `fit` is true.
    pub fn set_scene(&mut self, scene: DiagramScene, fit: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.scene = scene;
        self.drag = None;
        self.hover = None;
        self.rebuild_cards();
        self.rebuild_layers();
        self.rebuild_obstacles();
        self.rebuild_edges();
        self.refresh_content(cx);
        let kept = match &self.selection {
            Selection::None => true,
            Selection::Table(id) => self.card_index.contains_key(id),
            Selection::Edge(id) => self.edges.iter().any(|edge| &edge.id == id),
            Selection::Layer(id) => self.layer_boxes.iter().any(|layer| &layer.id == id),
        };
        if !kept {
            self.selection = Selection::None;
            cx.emit(DiagramCanvasEvent::SelectionChanged(Selection::None));
        }
        if fit {
            self.canvas.update(cx, |canvas, cx| canvas.request_fit(window, cx));
        }
        cx.notify();
    }

    pub fn scene(&self) -> &DiagramScene {
        &self.scene
    }

    pub fn canvas(&self) -> &Entity<PanZoomCanvas> {
        &self.canvas
    }

    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    pub fn select(&mut self, selection: Selection, cx: &mut Context<Self>) {
        if self.selection != selection {
            self.selection = selection.clone();
            cx.emit(DiagramCanvasEvent::SelectionChanged(selection));
            cx.notify();
        }
    }

    pub fn hovered_edge(&self) -> Option<&str> {
        self.hover.as_deref()
    }

    pub fn edge_points(&self, id: &str) -> Option<&[ScenePoint]> {
        self.edge_geometry(id).map(|edge| edge.points.as_slice())
    }

    /// The routed edge with relationship id `id`.
    pub fn edge_geometry(&self, id: &str) -> Option<&Rc<EdgeGeometry>> {
        self.edges.iter().find(|edge| edge.id == id)
    }

    /// Every routed edge. The `Rc` changes only when an edge was re-routed.
    pub fn edges(&self) -> &Rc<Vec<Rc<EdgeGeometry>>> {
        &self.edges
    }

    /// The scene rect of a drawn card (`id` is the table id).
    pub fn card_rect(&self, id: &str) -> Option<SceneRect> {
        self.card_index.get(id).map(|index| self.cards[*index].rect)
    }

    /// The ids of the drawn cards, in scene order.
    pub fn card_ids(&self) -> Vec<String> {
        self.cards.iter().map(|card| card.id.clone()).collect()
    }

    /// The box of a drawn (visible, positioned) layer.
    pub fn layer_rect(&self, id: &str) -> Option<SceneRect> {
        self.layer_boxes.iter().find(|layer| layer.id == id).map(|layer| layer.rect)
    }

    /// The 40 px header of a drawn layer (the part that takes presses).
    pub fn layer_header_rect(&self, id: &str) -> Option<SceneRect> {
        self.layer_boxes.iter().find(|layer| layer.id == id).map(|layer| layer.header)
    }

    /// The union of the cards and the visible layer boxes (the canvas content rect).
    pub fn content_rect(&self) -> Option<SceneRect> {
        self.cards
            .iter()
            .map(|card| card.rect)
            .chain(self.layer_boxes.iter().map(|layer| layer.rect))
            .reduce(|a, b| a.union(&b))
    }

    /// Gives the canvas the keyboard focus, so Space arms the pan key (a window-level key in Vue).
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.canvas.read(cx).focus_handle().clone();
        window.focus(&focus, cx);
    }

    /// `x1.2` around the viewport centre (R5).
    pub fn zoom_in(&mut self, cx: &mut Context<Self>) {
        self.zoom_by(ZOOM_BUTTON_FACTOR, cx);
    }

    /// `/1.2` around the viewport centre.
    pub fn zoom_out(&mut self, cx: &mut Context<Self>) {
        self.zoom_by(1. / ZOOM_BUTTON_FACTOR, cx);
    }

    fn zoom_by(&mut self, factor: f32, cx: &mut Context<Self>) {
        let (zoom, (w, h)) = {
            let viewport = self.canvas.read(cx).viewport();
            (viewport.zoom(), viewport.viewport_size())
        };
        let target = ER_ZOOM.clamp(zoom * factor);
        let centre = ViewPoint { x: w / 2., y: h / 2. };
        self.canvas.update(cx, |canvas, cx| canvas.set_zoom(target, Some(centre), cx));
    }

    pub fn fit(&mut self, cx: &mut Context<Self>) {
        self.canvas.update(cx, |canvas, cx| canvas.fit(cx));
    }

    /// `fitView({ nodes: [layerId, ...tableNames], padding: 0.15, minZoom: 0.05, maxZoom: 2 })`
    /// (SDD:644-654): fits the layer box and its drawn tables, centred.
    pub fn focus_layer(&mut self, layer_id: &str, cx: &mut Context<Self>) {
        let Some(layer) = self.scene.layers.iter().find(|layer| layer.id == layer_id) else { return };
        let members: Vec<SceneRect> = layer
            .table_names
            .iter()
            .filter_map(|name| self.card_index.get(name).map(|index| self.cards[*index].rect))
            .collect();
        let rect = self.layer_rect(layer_id).into_iter().chain(members).reduce(|a, b| a.union(&b));
        let Some(rect) = rect else { return };
        let (vw, vh) = self.canvas.read(cx).viewport().viewport_size();
        if !(vw > 0. && vh > 0. && rect.w > 0. && rect.h > 0.) {
            return;
        }
        let keep = 1. - 2. * ER_ZOOM.fit_padding;
        let zoom = ER_ZOOM.clamp((vw * keep / rect.w).min(vh * keep / rect.h).min(ER_ZOOM.fit_max));
        self.canvas.update(cx, |canvas, cx| {
            canvas.set_zoom(zoom, None, cx);
            canvas.center_on(rect.center(), cx);
        });
    }

    // ----------------------------------------------------------------------------------------
    // Geometry
    // ----------------------------------------------------------------------------------------

    /// `toVueFlowNodes` (VFA:24-62): the tables on the canvas, at their positions, in their layer colour.
    fn rebuild_cards(&mut self) {
        let scene = &self.scene;
        let mut raw_counts: HashMap<&str, usize> = HashMap::new();
        if scene.multi_schema {
            for table in &scene.tables {
                *raw_counts.entry(table.name.as_str()).or_default() += 1;
            }
        }
        let mut cards = Vec::new();
        for table in &scene.tables {
            let id = table.id(scene.multi_schema);
            let allow_raw = !scene.multi_schema || raw_counts.get(table.name.as_str()) == Some(&1);
            if !is_table_canvas_visible(&id, &scene.layers, allow_raw.then_some(table.name.as_str())) {
                continue;
            }
            let pos = scene
                .positions
                .get(&id)
                .or_else(|| if allow_raw { scene.positions.get(&table.name) } else { None })
                .copied()
                .unwrap_or_default();
            let color = scene
                .layers
                .iter()
                .find(|layer| layer.table_names.contains(&id))
                .or_else(|| scene.layers.iter().find(|layer| layer.table_names.contains(&table.name)))
                .map_or(DEFAULT_LAYER_COLOR, |layer| layer.color.as_str());
            let height = table_card_height(table.columns.len());
            let dom_height = table_card_dom_height(table.columns.len());
            cards.push(Card {
                id,
                rect: SceneRect { x: pos.x as f32, y: pos.y as f32, w: CARD_WIDTH as f32, h: dom_height as f32 },
                pos,
                height,
                color: parse_hex(color),
                text: Rc::new(card_text(table, &scene.relationships, scene.multi_schema)),
            });
        }
        self.card_index = cards.iter().enumerate().map(|(index, card)| (card.id.clone(), index)).collect();
        self.cards = cards;
    }

    /// `toVueFlowLayerNodes` (VFA:140-165): the visible layers that have a position.
    fn rebuild_layers(&mut self) {
        let boxes = self
            .scene
            .layers
            .iter()
            .filter(|layer| layer.visible)
            .filter_map(|layer| {
                let position = layer.position?;
                let width = layer.width.filter(|w| *w != 0.).map_or(LAYER_DEFAULT_WIDTH, |w| w as f32);
                let height = layer.height.filter(|h| *h != 0.).map_or(LAYER_DEFAULT_HEIGHT, |h| h as f32);
                let rect = SceneRect { x: position.x as f32, y: position.y as f32, w: width, h: height };
                // `absolute top-0 left-0 right-0 h-10` inside the 2 px border of an overflow-hidden box.
                let header = SceneRect {
                    x: rect.x + LAYER_BORDER,
                    y: rect.y + LAYER_BORDER,
                    w: (rect.w - 2. * LAYER_BORDER).max(0.),
                    h: (LAYER_HEADER_HEIGHT as f32).min((rect.h - 2. * LAYER_BORDER).max(0.)),
                };
                Some(LayerBox {
                    id: layer.id.clone(),
                    name: layer.name.clone(),
                    rect,
                    header,
                    color: parse_hex(&layer.color),
                    locked: layer.layout_mode == LayerLayoutMode::Free,
                })
            })
            .collect();
        self.layer_boxes = Rc::new(boxes);
    }

    /// `edgeObstacles` (SDD:487-515): every canvas-visible table that has a position, then every visible
    /// positioned layer.
    fn rebuild_obstacles(&mut self) {
        let scene = &self.scene;
        let mut obstacles = Vec::new();
        for table in &scene.tables {
            if !is_canvas_visible_table(table, &scene.layers, scene.multi_schema) {
                continue;
            }
            let id = table.id(scene.multi_schema);
            let Some(pos) = scene.positions.get(&id).or_else(|| scene.positions.get(&table.name)) else { continue };
            obstacles.push(ObstacleRect {
                id,
                x: pos.x,
                y: pos.y,
                width: CARD_WIDTH,
                height: table_card_height(table.columns.len()),
                kind: ObstacleKind::Table,
                table_names: Vec::new(),
            });
        }
        for layer in scene.layers.iter().filter(|layer| layer.visible) {
            let Some(position) = layer.position else { continue };
            obstacles.push(ObstacleRect {
                id: layer.id.clone(),
                x: position.x,
                y: position.y,
                width: layer.width.filter(|w| *w != 0.).unwrap_or(f64::from(LAYER_DEFAULT_WIDTH)),
                height: layer.height.filter(|h| *h != 0.).unwrap_or(f64::from(LAYER_DEFAULT_HEIGHT)),
                kind: ObstacleKind::Layer,
                table_names: layer.table_names.clone(),
            });
        }
        self.obstacle_index = obstacles.iter().enumerate().map(|(index, o)| (o.id.clone(), index)).collect();
        self.obstacles = obstacles;
    }

    /// Routes one relationship (`RelationshipEdge.vue` `buildRoutedPoints`, `toVueFlowEdges` for the
    /// handles). `None` when an end is not a drawn card.
    fn route(&self, rel: &DiagramRelationship) -> Option<EdgeGeometry> {
        let source = &self.cards[*self.card_index.get(&rel.source_table)?];
        let target = &self.cards[*self.card_index.get(&rel.target_table)?];
        let stored = self.scene.stored_waypoints.get(&rel.id).map(Vec::as_slice).filter(|w| !w.is_empty());
        let (source_side, target_side): (HandleSide, HandleSide) = stored
            .and_then(handles_from_waypoints)
            .unwrap_or_else(|| pick_handles(Some(source.pos), Some(target.pos), source.height, target.height));
        // The handles sit on the rendered card, so the anchors use its DOM height.
        let from = handle_anchor(source.pos, source_side, CARD_WIDTH, f64::from(source.rect.h));
        let to = handle_anchor(target.pos, target_side, CARD_WIDTH, f64::from(target.rect.h));
        let points = route_edge(
            from,
            to,
            source_side,
            target_side,
            stored,
            &self.obstacles,
            (rel.source_table.as_str(), rel.target_table.as_str()),
        );
        let (source_cardinality, target_cardinality) = badge_text(rel);
        Some(EdgeGeometry {
            id: rel.id.clone(),
            source: rel.source_table.clone(),
            target: rel.target_table.clone(),
            source_badge: scene_point_of(point_along_polyline(&points, SOURCE_BADGE_T)),
            target_badge: scene_point_of(point_along_polyline(&points, TARGET_BADGE_T)),
            points: points.iter().copied().map(scene_point_of).collect(),
            kind: rel.kind,
            source_cardinality,
            target_cardinality,
        })
    }

    /// `toVueFlowEdges` (VFA:97-100): the relationships whose two tables are on the canvas.
    fn rebuild_edges(&mut self) {
        let mut rels = Vec::new();
        let mut edges = Vec::new();
        for (index, rel) in self.scene.relationships.iter().enumerate() {
            if !is_table_canvas_visible(&rel.source_table, &self.scene.layers, None)
                || !is_table_canvas_visible(&rel.target_table, &self.scene.layers, None)
            {
                continue;
            }
            if let Some(edge) = self.route(rel) {
                rels.push(index);
                edges.push(Rc::new(edge));
            }
        }
        let mut by_table: HashMap<String, Vec<usize>> = HashMap::new();
        for (slot, edge) in edges.iter().enumerate() {
            by_table.entry(edge.source.clone()).or_default().push(slot);
            if edge.target != edge.source {
                by_table.entry(edge.target.clone()).or_default().push(slot);
            }
        }
        self.edge_rels = rels;
        self.edges = Rc::new(edges);
        self.edges_by_table = by_table;
    }

    /// Re-routes the edges of `table_ids` (and only those): every other `Rc<EdgeGeometry>` is kept.
    fn reroute_tables(&mut self, table_ids: &[String]) {
        self.reroute_around(table_ids, &[]);
    }

    /// Re-routes the edges of `table_ids` and every other edge whose polyline crosses one of `rects`
    /// inflated by the route offset: `edgeObstacles` (SDD:487-515) is a computed every edge reads, so in
    /// Vue the edges bend around a moving card live (A8). The other `Rc<EdgeGeometry>`s are kept.
    fn reroute_around(&mut self, table_ids: &[String], rects: &[SceneRect]) {
        let mut slots: Vec<usize> =
            table_ids.iter().filter_map(|id| self.edges_by_table.get(id)).flatten().copied().collect();
        let areas: Vec<SceneRect> = rects.iter().map(|rect| rect.inflate(EDGE_ROUTE_OFFSET as f32)).collect();
        if !areas.is_empty() {
            slots.extend(self.edges.iter().enumerate().filter_map(|(slot, edge)| {
                areas.iter().any(|area| polyline_hits_rect(&edge.points, area)).then_some(slot)
            }));
        }
        slots.sort_unstable();
        slots.dedup();
        if slots.is_empty() {
            return;
        }
        let mut edges: Vec<Rc<EdgeGeometry>> = self.edges.as_ref().clone();
        for slot in slots {
            if let Some(edge) = self.route(&self.scene.relationships[self.edge_rels[slot]]) {
                edges[slot] = Rc::new(edge);
            }
        }
        self.edges = Rc::new(edges);
    }

    /// Pushes the content rect and the rects a press must not pan from (cards, layer headers).
    fn refresh_content(&mut self, cx: &mut Context<Self>) {
        let content = self.content_rect().unwrap_or_default();
        let hit_rects: Vec<SceneRect> =
            self.cards.iter().map(|card| card.rect).chain(self.layer_boxes.iter().map(|layer| layer.header)).collect();
        self.canvas.update(cx, |canvas, cx| canvas.set_content(content, hit_rects, cx));
    }

    // ----------------------------------------------------------------------------------------
    // Selection and hover
    // ----------------------------------------------------------------------------------------

    /// The edge nearest to `at` within the pick distance (RE:157).
    fn nearest_edge(&self, at: ScenePoint) -> Option<&str> {
        self.edges
            .iter()
            .filter_map(|edge| {
                let distance = distance_to_polyline(&edge.points, at);
                (distance <= EDGE_PICK_DISTANCE).then_some((distance, edge.id.as_str()))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, id)| id)
    }

    /// `handlePaneClick` / `handleEdgeClick` (SDD:344-353).
    fn background_pressed(&mut self, at: ScenePoint, cx: &mut Context<Self>) {
        let selection = self.nearest_edge(at).map_or(Selection::None, |id| Selection::Edge(id.to_string()));
        self.select(selection, cx);
    }

    fn pointer_moved(&mut self, at: ScenePoint, cx: &mut Context<Self>) {
        if self.drag.is_some() {
            return;
        }
        // Cards sit above the edges: no edge is hovered through one.
        let over_card = self.cards.iter().any(|card| card.rect.contains(at));
        let hover = if over_card { None } else { self.nearest_edge(at).map(str::to_string) };
        self.set_hover(hover, cx);
    }

    fn set_hover(&mut self, hover: Option<String>, cx: &mut Context<Self>) {
        if self.hover != hover {
            self.hover = hover;
            cx.notify();
        }
    }

    // ----------------------------------------------------------------------------------------
    // Drag
    // ----------------------------------------------------------------------------------------

    fn scene_point(&self, window_pos: WindowPoint<Pixels>, cx: &App) -> ScenePoint {
        self.canvas.read(cx).scene_point(window_pos, cx)
    }

    /// A card press: selects the table and starts a drag (it never pans).
    fn begin_table_drag(&mut self, id: &str, window_pos: WindowPoint<Pixels>, cx: &mut Context<Self>) {
        let Some(index) = self.card_index.get(id).copied() else { return };
        self.select(Selection::Table(id.to_string()), cx);
        let start = self.scene_point(window_pos, cx);
        self.drag = Some(Drag::Table { id: id.to_string(), start, origin: self.cards[index].pos, moved: false });
        cx.notify();
    }

    /// A layer header press: drags the layer with its member tables (SDD:95-117).
    fn begin_layer_drag(&mut self, id: &str, window_pos: WindowPoint<Pixels>, cx: &mut Context<Self>) {
        let Some(layer) = self.scene.layers.iter().find(|layer| layer.id == id) else { return };
        let Some(origin) = layer.position else { return };
        let members = layer
            .table_names
            .iter()
            .filter_map(|name| self.card_index.get(name).map(|index| (name.clone(), self.cards[*index].pos)))
            .collect();
        let start = self.scene_point(window_pos, cx);
        self.drag = Some(Drag::Layer { id: id.to_string(), start, origin, members, moved: false });
        cx.notify();
    }

    fn move_card(&mut self, id: &str, pos: DiagramPosition) {
        let Some(index) = self.card_index.get(id).copied() else { return };
        let card = &mut self.cards[index];
        card.pos = pos;
        card.rect.x = pos.x as f32;
        card.rect.y = pos.y as f32;
        self.scene.positions.insert(id.to_string(), pos);
        if let Some(slot) = self.obstacle_index.get(id).copied() {
            self.obstacles[slot].x = pos.x;
            self.obstacles[slot].y = pos.y;
        }
    }

    /// A window mouse move while a card or layer drag runs.
    fn drag_move(&mut self, window_pos: WindowPoint<Pixels>, pressed: Option<MouseButton>, cx: &mut Context<Self>) {
        if self.drag.is_none() {
            return;
        }
        // A release outside the window may never reach us: a move with no button down ends the drag.
        if pressed != Some(MouseButton::Left) {
            self.finish_drag(cx);
            return;
        }
        let at = self.scene_point(window_pos, cx);
        let Some(drag) = self.drag.as_mut() else { return };
        let (start, moved) = match drag {
            Drag::Table { start, moved, .. } | Drag::Layer { start, moved, .. } => (*start, moved),
        };
        let first = !*moved;
        *moved = true;
        let (dx, dy) = (f64::from(at.x - start.x), f64::from(at.y - start.y));
        match self.drag.as_ref() {
            Some(Drag::Table { id, origin, .. }) => {
                let (id, pos) = (id.clone(), DiagramPosition { x: origin.x + dx, y: origin.y + dy });
                if first {
                    cx.emit(DiagramCanvasEvent::TableDragStarted);
                }
                let before = self.card_rect(&id);
                self.move_card(&id, pos);
                let rects: Vec<SceneRect> = before.into_iter().chain(self.card_rect(&id)).collect();
                self.reroute_around(&[id], &rects);
            }
            Some(Drag::Layer { id, origin, members, .. }) => {
                let (id, origin, members) = (id.clone(), *origin, members.clone());
                if first {
                    cx.emit(DiagramCanvasEvent::LayerDragStarted);
                }
                let position = DiagramPosition { x: origin.x + dx, y: origin.y + dy };
                if let Some(layer) = self.scene.layers.iter_mut().find(|layer| layer.id == id) {
                    layer.position = Some(position);
                }
                if let Some(slot) = self.obstacle_index.get(&id).copied() {
                    self.obstacles[slot].x = position.x;
                    self.obstacles[slot].y = position.y;
                }
                let mut moved_ids = Vec::new();
                let mut rects: Vec<SceneRect> = self.layer_rect(&id).into_iter().collect();
                for (name, from) in &members {
                    rects.extend(self.card_rect(name));
                    self.move_card(name, DiagramPosition { x: from.x + dx, y: from.y + dy });
                    rects.extend(self.card_rect(name));
                    moved_ids.push(name.clone());
                }
                self.rebuild_layers();
                rects.extend(self.layer_rect(&id));
                self.reroute_around(&moved_ids, &rects);
            }
            None => {}
        }
        cx.notify();
    }

    /// The release: a drag that moved clears the waypoints of the moved tables' edges
    /// (`clearWaypointsForTables`, SDD:239, :267), re-routes them, and reports the drop.
    fn finish_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        match drag {
            Drag::Table { id, moved: true, .. } => {
                self.clear_waypoints_of(std::slice::from_ref(&id));
                let top_left = self.cards[self.card_index[&id]].pos;
                self.refresh_content(cx);
                cx.emit(DiagramCanvasEvent::TableDropped { id, top_left });
            }
            Drag::Layer { id, members, moved: true, .. } => {
                let ids: Vec<String> = members.into_iter().map(|(name, _)| name).collect();
                self.clear_waypoints_of(&ids);
                self.refresh_content(cx);
                cx.emit(DiagramCanvasEvent::LayerDropped { id });
            }
            _ => {}
        }
        cx.notify();
    }

    fn clear_waypoints_of(&mut self, table_ids: &[String]) {
        let mut cleared = false;
        for id in table_ids {
            for slot in self.edges_by_table.get(id).into_iter().flatten() {
                cleared |= self.scene.stored_waypoints.remove(&self.edges[*slot].id).is_some();
            }
        }
        if cleared {
            self.reroute_tables(table_ids);
        }
    }
}

// -------------------------------------------------------------------------------------------------
// Drawing
// -------------------------------------------------------------------------------------------------

/// A border width per side, scaled with the zoom: top, right, bottom, left.
fn set_borders(element: &mut impl Styled, scale: CanvasScale, widths: [f32; 4]) {
    let borders = &mut element.style().border_widths;
    borders.top = Some(scale.px(widths[0]).into());
    borders.right = Some(scale.px(widths[1]).into());
    borders.bottom = Some(scale.px(widths[2]).into());
    borders.left = Some(scale.px(widths[3]).into());
}

fn shadow_sm(scale: CanvasScale, rem: Pixels) -> BoxShadow {
    let px_of = |n: f32| scale.px(n).to_pixels(rem);
    BoxShadow {
        color: gpui_kit::rgba(0x0000000d).into(),
        offset: point(px(0.), px_of(1.)),
        blur_radius: px_of(2.),
        spread_radius: px(0.),
        inset: false,
    }
}

/// `ring-1 ring-primary/30`.
fn ring_1(scale: CanvasScale, rem: Pixels, theme: &DbxTheme) -> BoxShadow {
    BoxShadow {
        color: with_opacity(theme.primary, 0.3).into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: scale.px(1.).to_pixels(rem),
        inset: false,
    }
}

/// `text-amber-500`.
const AMBER_500: u32 = 0xf59e0b;

/// What a card needs besides its text.
struct CardStyle<'a> {
    id: String,
    color: Rgba,
    selected: bool,
    theme: &'a DbxTheme,
    mono: SharedString,
    rem: Pixels,
    diagram: WeakEntity<DiagramCanvas>,
}

fn row_icon(scale: CanvasScale, kind: RowIcon, theme: &DbxTheme) -> AnyElement {
    let size = 12. * scale.zoom;
    match kind {
        RowIcon::Pk => icon(IconName::KeyRound, size, gpui_kit::rgb(AMBER_500)).into_any_element(),
        RowIcon::Fk => icon(IconName::Link2, size, theme.primary).into_any_element(),
        RowIcon::Relationship => icon(IconName::Link2, size, theme.muted_foreground).into_any_element(),
        RowIcon::None => div().size(scale.px(12.)).flex_shrink_0().into_any_element(),
    }
}

/// One table card (`TableNode.vue:60-102`), `360 x table_card_height` scene units.
fn card_element(scale: CanvasScale, text: &CardText, style: CardStyle<'_>) -> AnyElement {
    let theme = style.theme;
    let radius = scale.px(6.);

    let mut name_column = v_flex().min_w_0().flex_1().justify_center();
    if let Some(schema) = &text.schema_line {
        name_column = name_column.child(
            div()
                .truncate()
                .mb(scale.px(2.))
                .text_size(scale.px(10.))
                .line_height(scale.px(10.))
                .font_family(style.mono.clone())
                .text_color(theme.muted_foreground)
                .child(schema.clone()),
        );
    }
    name_column = name_column.child(
        div()
            .truncate()
            .text_size(scale.px(14.))
            .line_height(scale.px(17.5))
            .font_weight(FontWeight::MEDIUM)
            .child(text.title.clone()),
    );
    let mut count = div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .h(scale.px(20.))
        .px(scale.px(6.))
        .rounded(radius)
        .border_color(theme.border)
        .text_size(scale.px(10.))
        .line_height(scale.px(15.))
        .child(text.count.to_string());
    set_borders(&mut count, scale, [1.; 4]);
    let mut header = h_flex()
        .h(scale.px(44.))
        .flex_shrink_0()
        .items_center()
        .gap(scale.px(8.))
        .px(scale.px(12.))
        .bg(with_opacity(theme.muted, 0.4))
        .border_color(theme.border)
        .cursor(CursorStyle::OpenHand)
        .child(icon(IconName::Table2, 16. * scale.zoom, theme.muted_foreground))
        .child(name_column)
        .child(count);
    set_borders(&mut header, scale, [0., 0., 1., 0.]);

    let last = text.rows.len().saturating_sub(1);
    let rows = text.rows.iter().enumerate().map(|(index, row)| {
        let mut element = h_flex()
            .h(scale.px(24.))
            .min_w_0()
            .items_center()
            .gap(scale.px(6.))
            .px(scale.px(12.))
            .text_size(scale.px(12.))
            .border_color(with_opacity(theme.border, 0.4))
            .child(row_icon(scale, row.icon, theme))
            .child(div().min_w_0().flex_1().truncate().font_family(style.mono.clone()).child(row.name.clone()))
            .child(
                div()
                    .w(scale.px(COLUMN_TYPE_WIDTH))
                    .flex_shrink_0()
                    .truncate()
                    .text_right()
                    .text_size(scale.px(10.))
                    .text_color(theme.muted_foreground)
                    .child(row.data_type.clone()),
            );
        set_borders(&mut element, scale, [0., 0., if index == last { 0. } else { 1. }, 0.]);
        element
    });

    let mut shadow = vec![shadow_sm(scale, style.rem)];
    if style.selected {
        shadow.push(ring_1(scale, style.rem, theme));
    }
    let bar_radius = scale.px(5.);
    let mut bar = div().absolute().top_0().bottom_0().left_0().w(scale.px(3.)).bg(style.color);
    bar.style().corner_radii.top_left = Some(bar_radius.into());
    bar.style().corner_radii.bottom_left = Some(bar_radius.into());

    let (id, diagram) = (style.id.clone(), style.diagram.clone());
    let selector = style.id;
    let mut card = div()
        .id(SharedString::from(format!("diagram-card-{selector}")))
        .debug_selector({
            let selector = selector.clone();
            move || format!("diagram-card-{selector}")
        })
        .size_full()
        .relative()
        .rounded(radius)
        .pl(scale.px(3.))
        .bg(theme.background)
        .text_color(theme.foreground)
        .border_color(if style.selected { theme.primary } else { theme.border })
        .shadow(shadow)
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            // The press belongs to the topmost card only (gpui bubbles it to every hitbox under the
            // pointer, bottom last), and it takes the focus off a text box like a DOM mousedown does.
            cx.stop_propagation();
            diagram
                .update(cx, |canvas, cx| {
                    canvas.begin_table_drag(&id, event.position, cx);
                    canvas.focus(window, cx);
                })
                .ok();
        });
    set_borders(&mut card, scale, [1., 1., 1., 0.]);
    card.child(bar)
        .child(v_flex().size_full().overflow_hidden().rounded(radius).child(header).children(rows))
        .into_any_element()
}

/// The 40 px layer header (`LayerNode.vue:25-35`): the layer colour at 20 %, the name, the lock.
fn layer_header_element(scale: CanvasScale, layer: &LayerBox, diagram: WeakEntity<DiagramCanvas>) -> AnyElement {
    let id = layer.id.clone();
    let selector = layer.id.clone();
    let radius = scale.px(6.);
    let lock = if layer.locked { IconName::Lock } else { IconName::LockOpen };
    let mut header = h_flex()
        .id(SharedString::from(format!("diagram-layer-{}", layer.id)))
        .debug_selector(move || format!("diagram-layer-header-{selector}"))
        .size_full()
        .items_center()
        .gap(scale.px(8.))
        .px(scale.px(16.))
        .bg(with_opacity(layer.color, 0.2))
        .cursor(CursorStyle::OpenHand)
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(scale.px(14.))
                .line_height(scale.px(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(layer.color)
                .child(layer.name.clone()),
        )
        .child(div().ml_auto().flex_shrink_0().opacity(0.7).child(icon(lock, 12. * scale.zoom, layer.color)))
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            cx.stop_propagation();
            diagram
                .update(cx, |canvas, cx| {
                    canvas.begin_layer_drag(&id, event.position, cx);
                    canvas.focus(window, cx);
                })
                .ok();
        });
    header.style().corner_radii.top_left = Some(radius.into());
    header.style().corner_radii.top_right = Some(radius.into());
    header.into_any_element()
}

/// Everything the `paint_below` closure needs, resolved once per frame.
struct EdgePalette {
    foreign_key: Rgba,
    custom: Rgba,
    other: Rgba,
    hover: Rgba,
    badge_fill: Rgba,
    badge_border: Rgba,
    badge_border_hover: Rgba,
    badge_text: Rgba,
    badge_text_hover: Rgba,
    layer_fill: Rgba,
}

impl EdgePalette {
    fn new(theme: &DbxTheme) -> Self {
        Self {
            foreign_key: with_opacity(theme.primary, 0.55),
            custom: with_opacity(theme.primary, 0.7),
            other: with_opacity(theme.muted_foreground, 0.45),
            hover: gpui_kit::rgb(HOVER_BLUE),
            badge_fill: with_opacity(theme.background, 0.95),
            badge_border: with_opacity(theme.border, 0.8),
            badge_border_hover: gpui_kit::rgb(0x3b82f6),
            badge_text: theme.foreground,
            badge_text_hover: gpui_kit::rgb(HOVER_BLUE),
            layer_fill: with_opacity(theme.background, 0.4),
        }
    }

    fn idle(&self, kind: RelationshipKind) -> Rgba {
        match kind {
            RelationshipKind::ForeignKey => self.foreign_key,
            RelationshipKind::Custom => self.custom,
            RelationshipKind::Inferred => self.other,
        }
    }
}

impl gpui_kit::Render for DiagramCanvas {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let rem = window.rem_size();
        let weak = cx.entity().downgrade();
        let mono = cx.theme().mono_font_family.clone();
        let palette = EdgePalette::new(&theme);

        let edges = self.edges.clone();
        let layers = self.layer_boxes.clone();
        let highlighted: Option<String> = match &self.selection {
            Selection::Edge(id) => Some(id.clone()),
            _ => None,
        };
        let hovered = self.hover.clone();
        let mut badge_font = gpui_kit::font(mono.clone());
        badge_font.weight = FontWeight::SEMIBOLD;
        let moved = weak.clone();
        let left = weak.clone();

        let mut surface = pan_zoom_surface("diagram-surface", &self.canvas, cx)
            .paint_below(move |paint, window, cx| {
                // Layer boxes (LN:25-27), then every edge (RE:112-157), then every badge (RE:159-181).
                for layer in layers.iter() {
                    paint.fill_rect(layer.rect, 8., palette.layer_fill, window);
                    paint.stroke_rect(layer.rect, 8., LAYER_BORDER, layer.color, window);
                }
                let is_hot = |id: &str| hovered.as_deref() == Some(id) || highlighted.as_deref() == Some(id);
                for edge in edges.iter() {
                    let hot = is_hot(&edge.id);
                    let color = if hot { palette.hover } else { palette.idle(edge.kind) };
                    let width =
                        if hot { super::geometry::EDGE_STROKE_HOVER } else { super::geometry::EDGE_STROKE_IDLE };
                    // Only inferred relationships are dashed `5,5` (RE:121-126).
                    if edge.kind == RelationshipKind::Inferred {
                        paint.stroke_dashed(&edge.points, width as f32, &[5., 5.], color, window);
                    } else {
                        paint.stroke(&edge.points, width as f32, color, window);
                    }
                }
                for edge in edges.iter() {
                    let hot = is_hot(&edge.id);
                    let ends =
                        [(edge.source_badge, edge.source_cardinality), (edge.target_badge, edge.target_cardinality)];
                    for (at, cardinality) in ends {
                        let label = SharedString::from(cardinality_label(cardinality));
                        // Shaped, not assumed: the badge is `min-w-[1.1rem]` or the text plus `px-1`.
                        let glyph_width = paint.text_width(&label, BADGE_TEXT_SIZE, badge_font.clone(), window);
                        let width = badge_width(glyph_width);
                        let rect =
                            SceneRect { x: at.x - width / 2., y: at.y - BADGE_HEIGHT / 2., w: width, h: BADGE_HEIGHT };
                        paint.fill_rect(rect, 4., palette.badge_fill, window);
                        let border = if hot { palette.badge_border_hover } else { palette.badge_border };
                        paint.stroke_rect(rect, 4., 1., border, window);
                        let text_at = ScenePoint { x: at.x - glyph_width / 2., y: at.y + BADGE_TEXT_SIZE * 0.35 };
                        let color = if hot { palette.badge_text_hover } else { palette.badge_text };
                        paint.text(
                            text_at,
                            &label,
                            BADGE_TEXT_SIZE,
                            badge_font.clone(),
                            color,
                            crate::widgets::canvas::TextAnchor::Start,
                            window,
                            cx,
                        );
                    }
                }
            })
            .on_pointer_move(move |at, _, cx| {
                moved.update(cx, |canvas, cx| canvas.pointer_moved(at, cx)).ok();
            })
            .on_pointer_leave(move |_, cx| {
                left.update(cx, |canvas, cx| canvas.set_hover(None, cx)).ok();
            });

        for layer in self.layer_boxes.iter() {
            let weak = weak.clone();
            surface = surface.item(layer.header, |scale| layer_header_element(scale, layer, weak));
        }
        let selected_table = match &self.selection {
            Selection::Table(id) => Some(id.as_str()),
            _ => None,
        };
        for card in &self.cards {
            let text = card.text.clone();
            let style = CardStyle {
                id: card.id.clone(),
                color: card.color,
                selected: selected_table == Some(card.id.as_str()),
                theme: &theme,
                mono: mono.clone(),
                rem,
                diagram: weak.clone(),
            };
            surface = surface.item(card.rect, |scale| card_element(scale, &text, style));
        }

        let (move_to, release) = (weak.clone(), weak);
        div().debug_selector(|| "diagram-canvas".into()).relative().size_full().child(surface).when(
            self.drag.is_some(),
            |root| {
                root.child(window_drag(
                    true,
                    CursorStyle::ClosedHand,
                    move |event, _, cx| {
                        move_to
                            .update(cx, |canvas, cx| canvas.drag_move(event.position, event.pressed_button, cx))
                            .ok();
                    },
                    move |_, _, cx| {
                        release.update(cx, |canvas, cx| canvas.finish_drag(cx)).ok();
                    },
                ))
            },
        )
    }
}
