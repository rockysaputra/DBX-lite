//! The ER diagram canvas host (plan P4.5 Task 4): the card text (`TableNode.vue`), the routed edges
//! (`RelationshipEdge.vue`), layer boxes (`LayerNode.vue`), card and layer drags, selection, hover and the
//! zoom controls, in a test window. Written, not run (runs at Build 4).
//!
//! Rendered text cannot be read back from a gpui test window, so what a card says is checked through
//! `card_text` (the drawing uses it) and the rendered structure through `debug_selector`s. Like the
//! canvas tests they rely on several `run_until_parked` passes to chain paint, the deferred size sync,
//! the fit and the host's redraw, and on a 0.5 px tolerance (gpui rounds layout to device pixels).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use dbx_core::types::{ColumnInfo, ForeignKeyInfo};
use dbx_gpui::diagram::canvas::{
    er_canvas_config, DiagramCanvas, DiagramCanvasEvent, DiagramScene, Selection, ER_FIT_PADDING, ER_ZOOM,
    WHEEL_ZOOM_RATE, ZOOM_BUTTON_FACTOR,
};
use dbx_gpui::diagram::geometry::table_card_dom_height;
use dbx_gpui::diagram::model::{
    Cardinality, DiagramLayer, DiagramPosition, DiagramRelationship, DiagramTable, LayerLayoutMode, RelationshipKind,
};
use dbx_gpui::diagram::paint::{card_text, truncate_label, RowIcon};
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::widgets::canvas::{PanClamp, ScenePoint, ViewPoint, WheelMode, PAN_BUTTON_MIDDLE};
use gpui_kit::{
    point, px, size, AppContext as _, Entity, KeyDownEvent, Keystroke, Modifiers, MouseButton, Pixels, Point,
    ScrollDelta, ScrollEvent, TestAppContext, TouchPhase, VisualTestContext,
};
use serde_json::json;

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

fn column(name: &str, data_type: &str, primary_key: bool) -> ColumnInfo {
    serde_json::from_value(json!({
        "name": name, "data_type": data_type, "is_nullable": true, "column_default": null,
        "is_primary_key": primary_key, "is_unique": false, "extra": null, "comment": null,
        "numeric_precision": null, "numeric_scale": null, "character_maximum_length": null
    }))
    .expect("column")
}

fn foreign_key(column: &str, ref_table: &str, ref_column: &str) -> ForeignKeyInfo {
    serde_json::from_value(json!({
        "name": format!("fk_{column}"), "column": column, "ref_table": ref_table, "ref_column": ref_column
    }))
    .expect("foreign key")
}

/// Two columns: `id` (the key) and `name`.
fn table(name: &str) -> DiagramTable {
    DiagramTable {
        name: name.into(),
        schema: None,
        columns: vec![column("id", "integer", true), column("name", "text", false)],
        foreign_keys: Vec::new(),
        indexes: Vec::new(),
    }
}

fn relationship(id: &str, kind: RelationshipKind, source: &str, target: &str) -> DiagramRelationship {
    DiagramRelationship {
        id: id.into(),
        name: id.into(),
        kind,
        source_table: source.into(),
        source_column: "name".into(),
        target_table: target.into(),
        target_column: "id".into(),
        source_cardinality: Cardinality::Many,
        target_cardinality: Cardinality::One,
    }
}

fn pos(x: f64, y: f64) -> DiagramPosition {
    DiagramPosition { x, y }
}

fn layer(id: &str, names: &[&str], position: DiagramPosition, width: f64, height: f64) -> DiagramLayer {
    DiagramLayer {
        id: id.into(),
        name: id.into(),
        color: "#10b981".into(),
        table_names: names.iter().map(|n| n.to_string()).collect(),
        collapsed: false,
        visible: true,
        layout_mode: LayerLayoutMode::Free,
        position: Some(position),
        width: Some(width),
        height: Some(height),
    }
}

/// Four tables in a 2 x 2 grid (360 x 104 cards), `r1` a -> b and `r2` c -> d.
fn grid_scene() -> DiagramScene {
    DiagramScene {
        tables: ["a", "b", "c", "d"].iter().map(|n| table(n)).collect(),
        positions: BTreeMap::from([
            ("a".into(), pos(0., 0.)),
            ("b".into(), pos(600., 0.)),
            ("c".into(), pos(0., 300.)),
            ("d".into(), pos(600., 300.)),
        ]),
        layers: Vec::new(),
        relationships: vec![
            relationship("r1", RelationshipKind::ForeignKey, "a", "b"),
            relationship("r2", RelationshipKind::Custom, "c", "d"),
        ],
        multi_schema: false,
        stored_waypoints: BTreeMap::new(),
    }
}

// ---------------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------------

struct Shell {
    canvas: Entity<DiagramCanvas>,
    events: Rc<RefCell<Vec<DiagramCanvasEvent>>>,
    cx: VisualTestContext,
}

fn shell(cx: &mut TestAppContext) -> Shell {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(I18n::new(Locale::En));
    });
    let slot: Rc<RefCell<Option<Entity<DiagramCanvas>>>> = Rc::default();
    let events: Rc<RefCell<Vec<DiagramCanvasEvent>>> = Rc::default();
    let (out, log) = (slot.clone(), events.clone());
    let window = cx.add_window(move |window, cx| {
        dbx_gpui::theme::apply(window, cx);
        let canvas = cx.new(|cx| DiagramCanvas::new(window, cx));
        cx.subscribe(&canvas, move |_, _, event: &DiagramCanvasEvent, _| log.borrow_mut().push(event.clone())).detach();
        *out.borrow_mut() = Some(canvas.clone());
        gpui_kit::component::Root::new(canvas, window, cx)
    });
    let canvas = slot.borrow_mut().take().expect("canvas");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    cx.run_until_parked();
    Shell { canvas, events, cx }
}

impl Shell {
    fn settle(&mut self) {
        for _ in 0..5 {
            self.cx.run_until_parked();
        }
    }

    /// `set_scene` with a fit, then enough passes for the fit to run (paint -> deferred sync -> redraw).
    fn show(&mut self, scene: DiagramScene) {
        let canvas = self.canvas.clone();
        self.cx.update(|window, app| canvas.update(app, |c, cx| c.set_scene(scene, true, window, cx)));
        self.settle();
    }

    fn pan_zoom(&self) -> Entity<dbx_gpui::widgets::canvas::PanZoomCanvas> {
        self.canvas.read_with(&self.cx, |c, _| c.canvas().clone())
    }

    fn zoom(&self) -> f32 {
        self.pan_zoom().read_with(&self.cx, |c, _| c.viewport().zoom())
    }

    fn scroll(&self) -> (f32, f32) {
        self.pan_zoom().read_with(&self.cx, |c, _| {
            let scroll = c.viewport().transform().scroll;
            (scroll.x, scroll.y)
        })
    }

    fn rem_scale(&mut self) -> f32 {
        self.cx.update(|window, _| f32::from(window.rem_size()) / 16.)
    }

    fn events(&self) -> Vec<DiagramCanvasEvent> {
        self.events.borrow().clone()
    }

    fn count(&self, wanted: &DiagramCanvasEvent) -> usize {
        self.events.borrow().iter().filter(|event| *event == wanted).count()
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn has_card(&mut self, id: &str) -> bool {
        let selector: &'static str = Box::leak(format!("diagram-card-{id}").into_boxed_str());
        self.has(selector)
    }

    /// The window position of a scene point.
    fn at(&mut self, p: ScenePoint) -> Point<Pixels> {
        let scale = self.rem_scale();
        let origin = self.cx.debug_bounds("diagram-canvas").expect("diagram-canvas").origin;
        let view = self.pan_zoom().read_with(&self.cx, |c, _| c.viewport().transform().to_view(p));
        origin + point(px(view.x * scale), px(view.y * scale))
    }

    fn card_center(&mut self, id: &str) -> Point<Pixels> {
        let rect = self.canvas.read_with(&self.cx, |c, _| c.card_rect(id)).expect("card");
        self.at(rect.center())
    }

    /// A drag with the real mouse: down, a settle (the drag layer appears), moves, up.
    fn drag(&mut self, from: Point<Pixels>, by: (f32, f32)) {
        self.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        self.settle();
        let to = from + point(px(by.0), px(by.1));
        self.cx.simulate_mouse_move(from + point(px(by.0 / 2.), px(by.1 / 2.)), MouseButton::Left, Modifiers::none());
        self.settle();
        self.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        self.settle();
        self.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        self.settle();
    }

    fn selection(&self) -> Selection {
        self.canvas.read_with(&self.cx, |c, _| c.selection().clone())
    }
}

fn close(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

fn close64(a: f64, b: f64, eps: f64) -> bool {
    (a - b).abs() <= eps
}

// ---------------------------------------------------------------------------------------------
// Pure text (TN:49-52, :60-102)
// ---------------------------------------------------------------------------------------------

#[test]
fn truncate_label_counts_utf16() {
    // TN:49-52: `value.length <= max` keeps the value; else `slice(0, max(1, max - 1)) + "…"`.
    let ascii = "a".repeat(36);
    assert_eq!(truncate_label(&ascii, 36), ascii, "36 ASCII units fit");
    let long = "a".repeat(37);
    assert_eq!(truncate_label(&long, 36), format!("{}…", "a".repeat(35)));
    // An astral character is two UTF-16 units: 35 + 2 = 37 > 36.
    let astral = format!("{}😀", "a".repeat(35));
    assert_eq!(truncate_label(&astral, 36), format!("{}…", "a".repeat(35)));
    // 34 units + one astral = 36 units: kept whole.
    let fits = format!("{}😀", "a".repeat(34));
    assert_eq!(truncate_label(&fits, 36), fits);
    // The cut never lands inside the pair: the whole character goes.
    let cut = format!("{}😀tail", "a".repeat(34));
    assert_eq!(truncate_label(&cut, 36), format!("{}…", "a".repeat(34)));
    // `max(1, max - 1)` keeps at least one unit.
    assert_eq!(truncate_label("abc", 1), "a…");
    assert_eq!(truncate_label("", 40), "");
}

#[test]
fn card_text_rows_and_icons() {
    let mut orders = table("orders");
    orders.columns = vec![
        column("id", "integer", true),
        column("customer_id", "integer", false),
        column("note", "text", false),
        column("ref_code", "varchar(255)", false),
        column(&"x".repeat(50), &"t".repeat(30), false),
    ];
    orders.foreign_keys = vec![foreign_key("customer_id", "customers", "id")];
    let mut rel = relationship("r", RelationshipKind::Custom, "orders", "customers");
    rel.source_column = "ref_code".into();
    rel.target_column = "id".into();

    let text = card_text(&orders, &[rel.clone()], false);
    assert_eq!(text.title, "orders");
    assert_eq!(text.count, 5, "the count badge is the column count");
    assert_eq!(text.schema_line, None, "no schema line without multi-schema");
    let icons: Vec<RowIcon> = text.rows.iter().map(|row| row.icon).collect();
    assert_eq!(icons, vec![RowIcon::Pk, RowIcon::Fk, RowIcon::None, RowIcon::Relationship, RowIcon::None]);
    assert_eq!(text.rows[0].name, "id");
    assert_eq!(text.rows[3].data_type, "varchar(255)");
    // Names are cut at 36 and types at 22 (TN:90-95).
    assert_eq!(text.rows[4].name, format!("{}…", "x".repeat(35)));
    assert_eq!(text.rows[4].data_type, format!("{}…", "t".repeat(21)));

    // The relationship column also matches the table's bare name and, in multi-schema mode, `schema.name`.
    let mut sales = table("orders");
    sales.schema = Some("sales".into());
    sales.columns = vec![column("id", "integer", false), column("ref_code", "text", false)];
    let mut by_id = rel.clone();
    by_id.source_table = "sales.orders".into();
    let multi = card_text(&sales, &[by_id], true);
    assert_eq!(multi.schema_line.as_deref(), Some("sales"));
    assert_eq!(multi.rows[1].icon, RowIcon::Relationship);
    // A bare-name relationship still matches (`relationship.sourceTable === table.name`).
    let bare = card_text(&sales, &[rel], true);
    assert_eq!(bare.rows[1].icon, RowIcon::Relationship);
    // A table without a schema never shows the line, multi-schema or not.
    assert_eq!(card_text(&table("t"), &[], true).schema_line, None);
    // The table name is cut at 40.
    assert_eq!(card_text(&table(&"n".repeat(41)), &[], false).title, format!("{}…", "n".repeat(39)));
}

#[test]
fn er_config_uses_the_vue_flow_values() {
    let config = er_canvas_config();
    assert_eq!(config.limits, ER_ZOOM);
    assert_eq!((ER_ZOOM.min, ER_ZOOM.max, ER_ZOOM.fit_max, ER_ZOOM.fit_padding), (0.05, 2.0, 2.0, ER_FIT_PADDING));
    // vue-flow keeps w / (1 + 0.15) of the viewport for `padding: 0.15` (review A1): 1 - 2p = 1 / 1.15.
    assert!(close(1. - 2. * ER_FIT_PADDING, 1. / 1.15, 1e-6));
    // vue-flow pans with the left and middle buttons (ledger (a)); explain pans with every button.
    assert!(!config.pan_any_button && config.pan_buttons == PAN_BUTTON_MIDDLE);
    assert!(dbx_gpui::widgets::canvas::CanvasConfig::EXPLAIN.pan_any_button);
    assert_eq!(ER_ZOOM.round_decimals, None);
    assert_eq!(config.clamp, PanClamp::Free);
    assert_eq!(config.wheel, WheelMode::Zoom);
    assert!(config.pinch_zoom && config.space_drag_pans && config.background_drag_pans);
    // d3-zoom's `2^(-deltaY * 0.002)` as `exp(-deltaY * rate)`.
    assert!(close(config.wheel_zoom_rate, 0.002 * std::f32::consts::LN_2, 1e-9));
    assert_eq!(config.wheel_zoom_rate, WHEEL_ZOOM_RATE);
    assert_eq!(ZOOM_BUTTON_FACTOR, 1.2);
    // The fraction survives: no 2-decimal rounding at the ER limits.
    assert_eq!(ER_ZOOM.clamp(0.0701), 0.0701);
    assert_eq!(ER_ZOOM.clamp(0.001), 0.05);
    assert_eq!(ER_ZOOM.clamp(9.), 2.);
}

// ---------------------------------------------------------------------------------------------
// The canvas
// ---------------------------------------------------------------------------------------------

#[gpui_kit::test]
fn one_card_per_table_one_polyline_per_visible_edge(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    shell.show(grid_scene());

    for id in ["a", "b", "c", "d"] {
        assert!(shell.has_card(id), "card {id} is rendered");
    }
    let (ids, edges) = shell.canvas.read_with(&shell.cx, |c, _| (c.card_ids(), c.edges().clone()));
    assert_eq!(ids, vec!["a", "b", "c", "d"]);
    assert_eq!(edges.len(), 2, "one polyline per visible edge");
    for edge in edges.iter() {
        assert!(edge.points.len() >= 2, "{} has a polyline", edge.id);
    }
    // A badge anchor lies on the polyline's span: 18 % and 82 % of the arc length (RE:15-16).
    let r1 = shell.canvas.read_with(&shell.cx, |c, _| c.edge_geometry("r1").cloned()).expect("r1");
    assert!(r1.source_badge.x <= r1.target_badge.x);
    // The edges end on the card borders: the handle midpoints (`handle_anchor`).
    let first = r1.points.first().copied().expect("first");
    let a = shell.canvas.read_with(&shell.cx, |c, _| c.card_rect("a")).expect("a");
    assert!(close(first.x, a.right(), 0.01) && close(first.y, a.y + a.h / 2., 0.01), "{first:?} vs {a:?}");
}

#[gpui_kit::test]
fn hidden_layer_members_and_their_edges_are_not_drawn(cx: &mut TestAppContext) {
    let mut scene = grid_scene();
    // `c` and `d` sit in a hidden layer; `r1` stays, `r2` goes (VFA:97-100).
    let mut hidden = layer("L1", &["c", "d"], pos(-20., 240.), 1000., 200.);
    hidden.visible = false;
    scene.layers = vec![hidden];
    let mut shell = shell(cx);
    shell.show(scene);

    assert!(shell.has_card("a") && shell.has_card("b"));
    assert!(!shell.has_card("c") && !shell.has_card("d"), "members of a hidden layer have no card");
    let (ids, edges, layer_rect) =
        shell.canvas.read_with(&shell.cx, |c, _| (c.card_ids(), c.edges().clone(), c.layer_rect("L1")));
    assert_eq!(ids, vec!["a", "b"]);
    assert_eq!(edges.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), vec!["r1"]);
    assert_eq!(layer_rect, None, "a hidden layer has no box");
}

#[gpui_kit::test]
fn card_press_drags_not_pans(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    shell.show(grid_scene());
    let scroll = shell.scroll();
    let zoom = shell.zoom();
    let scale = shell.rem_scale();
    let start = shell.canvas.read_with(&shell.cx, |c, _| c.card_rect("a")).expect("a");

    let from = shell.card_center("a");
    shell.drag(from, (60., 40.));

    assert_eq!(shell.scroll(), scroll, "a card press never pans");
    assert_eq!(shell.selection(), Selection::Table("a".into()));
    assert_eq!(shell.count(&DiagramCanvasEvent::TableDragStarted), 1, "TableDragStarted fires once");
    let dropped: Vec<_> = shell
        .events()
        .into_iter()
        .filter_map(|event| match event {
            DiagramCanvasEvent::TableDropped { id, top_left } => Some((id, top_left)),
            _ => None,
        })
        .collect();
    assert_eq!(dropped.len(), 1);
    let (id, top_left) = &dropped[0];
    assert_eq!(id, "a");
    // delta in scene units = window px / (rem / 16) / zoom.
    let (dx, dy) = (f64::from(60. / scale / zoom), f64::from(40. / scale / zoom));
    assert!(close64(top_left.x, f64::from(start.x) + dx, 0.5), "{top_left:?} from {start:?} by ({dx}, {dy})");
    assert!(close64(top_left.y, f64::from(start.y) + dy, 0.5), "{top_left:?} from {start:?} by ({dx}, {dy})");
    // The scene holds the new position and the card follows it.
    let scene_pos = shell.canvas.read_with(&shell.cx, |c, _| c.scene().positions["a"]);
    assert_eq!(&scene_pos, top_left);
    let rect = shell.canvas.read_with(&shell.cx, |c, _| c.card_rect("a")).expect("a");
    assert!(close(rect.x, top_left.x as f32, 0.01) && close(rect.y, top_left.y as f32, 0.01));
}

#[gpui_kit::test]
fn drag_updates_only_attached_edges(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    shell.show(grid_scene());
    let (r1_before, r2_before) = shell.canvas.read_with(&shell.cx, |c, _| {
        (c.edge_geometry("r1").cloned().unwrap(), c.edge_geometry("r2").cloned().unwrap())
    });

    let from = shell.card_center("a");
    shell.drag(from, (0., 90.));

    let (r1_after, r2_after) = shell.canvas.read_with(&shell.cx, |c, _| {
        (c.edge_geometry("r1").cloned().unwrap(), c.edge_geometry("r2").cloned().unwrap())
    });
    assert!(!Rc::ptr_eq(&r1_before, &r1_after), "the edge of the dragged table is re-routed");
    assert_ne!(r1_before.points, r1_after.points);
    assert!(Rc::ptr_eq(&r2_before, &r2_after), "an edge of two other tables keeps its geometry (same Rc)");
}

#[gpui_kit::test]
fn edge_geometry_cached_between_frames(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    shell.show(grid_scene());
    let before = shell.canvas.read_with(&shell.cx, |c, _| c.edges().clone());
    let each: Vec<_> = before.iter().cloned().collect();

    for _ in 0..2 {
        let canvas = shell.canvas.clone();
        canvas.update(&mut shell.cx, |_, cx| cx.notify());
        shell.settle();
    }
    // Panning and zooming redraw too, and still do not route again.
    shell.pan_zoom().update(&mut shell.cx, |c, cx| c.set_zoom(0.5, None, cx));
    shell.settle();

    let after = shell.canvas.read_with(&shell.cx, |c, _| c.edges().clone());
    assert!(Rc::ptr_eq(&before, &after), "no set_scene, no re-route: the same geometry");
    for (a, b) in each.iter().zip(after.iter()) {
        assert!(Rc::ptr_eq(a, b));
    }
}

#[gpui_kit::test]
fn layer_header_drag_moves_members(cx: &mut TestAppContext) {
    let mut scene = grid_scene();
    scene.relationships.clear();
    // The layer holds `a` and `b` (y 150 and below its 40 px header at y 100); `c` and `d` stay outside.
    scene.positions.insert("a".into(), pos(100., 150.));
    scene.positions.insert("b".into(), pos(600., 150.));
    scene.positions.insert("c".into(), pos(100., 500.));
    scene.positions.insert("d".into(), pos(600., 500.));
    scene.layers = vec![layer("L1", &["a", "b"], pos(60., 100.), 960., 200.)];
    let mut shell = shell(cx);
    shell.show(scene);
    assert!(shell.has("diagram-layer-header-L1"), "the layer header is an item");
    let scroll = shell.scroll();
    let (zoom, scale) = (shell.zoom(), shell.rem_scale());

    let header = shell.canvas.read_with(&shell.cx, |c, _| c.layer_header_rect("L1")).expect("header");
    let from = shell.at(header.center());
    shell.drag(from, (50., 30.));

    assert_eq!(shell.scroll(), scroll, "a header press drags the layer and never pans");
    assert_eq!(shell.count(&DiagramCanvasEvent::LayerDragStarted), 1);
    assert_eq!(shell.count(&DiagramCanvasEvent::LayerDropped { id: "L1".into() }), 1);
    let (dx, dy) = (f64::from(50. / scale / zoom), f64::from(30. / scale / zoom));
    let (positions, layer_position) =
        shell.canvas.read_with(&shell.cx, |c, _| (c.scene().positions.clone(), c.scene().layers[0].position.unwrap()));
    assert!(
        close64(layer_position.x, 60. + dx, 0.5) && close64(layer_position.y, 100. + dy, 0.5),
        "{layer_position:?}"
    );
    for (id, (x, y)) in [("a", (100., 150.)), ("b", (600., 150.))] {
        let moved = positions[id];
        assert!(
            close64(moved.x, x + dx, 0.5) && close64(moved.y, y + dy, 0.5),
            "{id} moved by the layer's delta: {moved:?}"
        );
    }
    assert_eq!(positions["c"], pos(100., 500.), "tables outside the layer stay");
    assert_eq!(positions["d"], pos(600., 500.));
}

#[gpui_kit::test]
fn background_press_selects_edge_within_14px(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    shell.show(grid_scene());
    // The middle of the longest segment of `r1`, then 10 scene px beside it (inside the pick distance).
    let points = shell.canvas.read_with(&shell.cx, |c, _| c.edge_points("r1").map(<[_]>::to_vec)).expect("r1");
    let (a, b) = points
        .windows(2)
        .map(|w| (w[0], w[1]))
        .max_by(|p, q| {
            let (lp, lq) = ((p.0.x - p.1.x).hypot(p.0.y - p.1.y), (q.0.x - q.1.x).hypot(q.0.y - q.1.y));
            lp.total_cmp(&lq)
        })
        .expect("a segment");
    let mid = ScenePoint { x: (a.x + b.x) / 2., y: (a.y + b.y) / 2. };
    let beside = |gap: f32| {
        if (a.y - b.y).abs() < 0.01 {
            ScenePoint { x: mid.x, y: mid.y + gap }
        } else {
            ScenePoint { x: mid.x + gap, y: mid.y }
        }
    };

    let near = shell.at(beside(10.));
    shell.cx.simulate_mouse_down(near, MouseButton::Left, Modifiers::none());
    shell.settle();
    shell.cx.simulate_mouse_up(near, MouseButton::Left, Modifiers::none());
    shell.settle();
    assert_eq!(shell.selection(), Selection::Edge("r1".into()), "10 px away is inside the 14 px pick");

    // A press 30 scene px away hits no edge and clears the selection (SDD:350-353).
    let far = shell.at(beside(30.));
    shell.cx.simulate_mouse_down(far, MouseButton::Left, Modifiers::none());
    shell.settle();
    shell.cx.simulate_mouse_up(far, MouseButton::Left, Modifiers::none());
    shell.settle();
    assert_eq!(shell.selection(), Selection::None);
    assert!(shell.events().contains(&DiagramCanvasEvent::SelectionChanged(Selection::Edge("r1".into()))));
}

#[gpui_kit::test]
fn hover_highlights_nearest_edge(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    shell.show(grid_scene());
    let points = shell.canvas.read_with(&shell.cx, |c, _| c.edge_points("r2").map(<[_]>::to_vec)).expect("r2");
    let (a, b) = points
        .windows(2)
        .map(|w| (w[0], w[1]))
        .max_by(|p, q| {
            let (lp, lq) = ((p.0.x - p.1.x).hypot(p.0.y - p.1.y), (q.0.x - q.1.x).hypot(q.0.y - q.1.y));
            lp.total_cmp(&lq)
        })
        .expect("a segment");
    let on = ScenePoint { x: (a.x + b.x) / 2., y: (a.y + b.y) / 2. };
    // Hover and focus need an active window (and reset the mouse on the next park).
    shell.cx.update(|window, _| window.activate_window());
    shell.settle();

    let over = shell.at(on);
    shell.cx.simulate_mouse_move(over, None, Modifiers::none());
    shell.settle();
    assert_eq!(shell.canvas.read_with(&shell.cx, |c, _| c.hovered_edge().map(str::to_string)), Some("r2".into()));

    // Over a card nothing is hovered, even within 14 px of an edge end.
    let card = shell.card_center("a");
    shell.cx.simulate_mouse_move(card, None, Modifiers::none());
    shell.settle();
    assert_eq!(shell.canvas.read_with(&shell.cx, |c, _| c.hovered_edge().map(str::to_string)), None);
}

#[gpui_kit::test]
fn zoom_buttons_step_by_1_2_around_centre(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    shell.show(grid_scene());
    shell.pan_zoom().update(&mut shell.cx, |c, cx| c.set_zoom(1.0, None, cx));
    shell.settle();
    let centre = |shell: &Shell| {
        shell.pan_zoom().read_with(&shell.cx, |c, _| {
            let (w, h) = c.viewport().viewport_size();
            (c.viewport().transform().to_scene(ViewPoint { x: w / 2., y: h / 2. }), w, h)
        })
    };
    let (under, w, h) = centre(&shell);
    assert!(w > 0. && h > 0.);

    let canvas = shell.canvas.clone();
    canvas.update(&mut shell.cx, |c, cx| c.zoom_in(cx));
    shell.settle();
    assert!(close(shell.zoom(), 1.2, 1e-4), "1.0 -> 1.2, got {}", shell.zoom());
    let (now, ..) = centre(&shell);
    assert!(close(now.x, under.x, 0.01) && close(now.y, under.y, 0.01), "zoom keeps the centre: {under:?} -> {now:?}");

    canvas.update(&mut shell.cx, |c, cx| c.zoom_in(cx));
    shell.settle();
    assert!(close(shell.zoom(), 1.44, 1e-4), "1.2 -> 1.44, got {}", shell.zoom());

    canvas.update(&mut shell.cx, |c, cx| c.zoom_out(cx));
    shell.settle();
    assert!(close(shell.zoom(), 1.2, 1e-4), "1.44 -> 1.2, got {}", shell.zoom());

    // At the floor the button changes nothing.
    shell.pan_zoom().update(&mut shell.cx, |c, cx| c.set_zoom(0.05, None, cx));
    shell.settle();
    canvas.update(&mut shell.cx, |c, cx| c.zoom_out(cx));
    shell.settle();
    assert_eq!(shell.zoom(), 0.05);
    // And at the ceiling.
    shell.pan_zoom().update(&mut shell.cx, |c, cx| c.set_zoom(2.0, None, cx));
    shell.settle();
    canvas.update(&mut shell.cx, |c, cx| c.zoom_in(cx));
    shell.settle();
    assert_eq!(shell.zoom(), 2.0);
}

#[gpui_kit::test]
fn wheel_zoom_not_rounded_at_er_limits(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    shell.show(grid_scene());
    shell.pan_zoom().update(&mut shell.cx, |c, cx| c.set_zoom(0.5, None, cx));
    shell.settle();
    let over = shell.card_center("a");

    // One window pixel of wheel is `1 / rem_scale` design px: exp(dy x rate) - 1 stays far below the 0.005
    // a 2-decimal round would keep.
    let dy = 1. / shell.rem_scale();
    shell.cx.simulate_event(ScrollEvent {
        position: over,
        delta: ScrollDelta::Pixels(point(px(0.), px(1.))),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
        source: Default::default(),
    });
    shell.settle();
    let zoom = shell.zoom();
    assert!(zoom > 0.5, "a dy of 1 changes the zoom, got {zoom}");
    assert!(close(zoom, 0.5 * (dy * WHEEL_ZOOM_RATE).exp(), 1e-5), "d3-zoom's rate: {zoom}");
}

#[gpui_kit::test]
fn fit_covers_cards_and_layers(cx: &mut TestAppContext) {
    let mut scene = grid_scene();
    // The layer box reaches well beyond the cards on the left and the top.
    scene.layers = vec![layer("L1", &["a"], pos(-500., -400.), 1000., 500.)];
    let mut shell = shell(cx);
    shell.show(scene);

    let content = shell.canvas.read_with(&shell.cx, |c, _| c.content_rect()).expect("content");
    let cards = ["a", "b", "c", "d"]
        .iter()
        .map(|id| shell.canvas.read_with(&shell.cx, |c, _| c.card_rect(id)).expect("card"))
        .reduce(|a, b| a.union(&b))
        .expect("cards");
    let layer_rect = shell.canvas.read_with(&shell.cx, |c, _| c.layer_rect("L1")).expect("layer");
    let expected = cards.union(&layer_rect);
    assert_eq!(content, expected, "the content rect is the cards union the layer boxes");
    assert_eq!(
        shell.pan_zoom().read_with(&shell.cx, |c, _| c.viewport().content_rect()),
        expected,
        "the canvas fits that rect"
    );

    // vue-flow `getTransformForBounds` with padding 0.15 (SDD:315): the usable size is `w / 1.15`, max zoom 2
    // (review A1: the old `1 - 2 x 0.15` fit ~20 % too far out).
    let (vw, vh) = shell.pan_zoom().read_with(&shell.cx, |c, _| c.viewport().viewport_size());
    let want = (vw / (1.15 * expected.w)).min(vh / (1.15 * expected.h)).min(2.);
    assert!(close(shell.zoom(), want, 1e-3), "zoom {} vs {want}", shell.zoom());
    let visible = shell.pan_zoom().read_with(&shell.cx, |c, _| c.viewport().visible_scene_rect());
    assert!(
        visible.x <= expected.x
            && visible.y <= expected.y
            && visible.right() >= expected.right()
            && visible.bottom() >= expected.bottom(),
        "{visible:?} shows {expected:?}"
    );
    let centre = visible.center();
    assert!(close(centre.x, expected.center().x, 0.5) && close(centre.y, expected.center().y, 0.5), "centred");

    // A single small table fits at the zoom ceiling, not beyond.
    let mut lonely = grid_scene();
    lonely.tables.truncate(1);
    lonely.relationships.clear();
    shell.show(lonely);
    assert!(close(shell.zoom(), 2.0, 1e-3), "zoom {}", shell.zoom());
}

#[gpui_kit::test]
fn space_drag_pans_over_cards(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    shell.show(grid_scene());
    // The canvas takes the keyboard focus (needs an active window), then Space arms the pan.
    shell.cx.update(|window, _| window.activate_window());
    shell.settle();
    let canvas = shell.canvas.clone();
    shell.cx.update(|window, cx| canvas.update(cx, |c, cx| c.focus(window, cx)));
    shell.settle();
    shell.cx.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse("space").unwrap(),
        is_held: false,
        prefer_character_input: false,
    });
    shell.settle();
    let before = shell.scroll();

    let from = shell.card_center("a");
    shell.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    shell.settle();
    shell.cx.simulate_mouse_move(from + point(px(-40.), px(-25.)), MouseButton::Left, Modifiers::none());
    shell.settle();
    let after = shell.scroll();
    assert!(
        after.0 > before.0 && after.1 > before.1,
        "dragging left and up scrolls right and down: {before:?} -> {after:?}"
    );
    shell.cx.simulate_mouse_up(from, MouseButton::Left, Modifiers::none());
    shell.settle();

    // The card never saw the press: no selection, no drag.
    assert_eq!(shell.selection(), Selection::None);
    assert_eq!(shell.count(&DiagramCanvasEvent::TableDragStarted), 0);
    let scene_pos = shell.canvas.read_with(&shell.cx, |c, _| c.scene().positions["a"]);
    assert_eq!(scene_pos, pos(0., 0.));
}

#[gpui_kit::test]
fn selection_survives_a_reload_that_keeps_the_table(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    shell.show(grid_scene());
    shell.canvas.update(&mut shell.cx, |c, cx| c.select(Selection::Table("b".into()), cx));
    assert_eq!(shell.selection(), Selection::Table("b".into()));
    // A reload that keeps the table keeps the selection; one that drops it clears it.
    shell.show(grid_scene());
    assert_eq!(shell.selection(), Selection::Table("b".into()));
    let mut smaller = grid_scene();
    smaller.tables.retain(|t| t.name != "b");
    smaller.relationships.retain(|r| r.id != "r1");
    shell.show(smaller);
    assert_eq!(shell.selection(), Selection::None);
}

/// The card box is the rendered DOM height (`border` 2 + `h-11` + `h-6` rows, ledger (b)), not Vue's layout
/// estimate; the edge anchors sit on that box.
#[gpui_kit::test]
fn card_box_is_the_dom_height(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    shell.show(grid_scene());
    let a = shell.canvas.read_with(&shell.cx, |c, _| c.card_rect("a")).expect("a");
    assert_eq!(a.h, 94., "2 + 44 + 2 x 24");
    assert_eq!(f64::from(a.h), table_card_dom_height(2));
    assert_eq!(table_card_dom_height(0), 46.);
}

/// Review A2: gpui bubbles a press to every hitbox under the pointer; only the topmost card takes it.
#[gpui_kit::test]
fn overlapping_card_press_picks_the_top_card(cx: &mut TestAppContext) {
    let mut scene = grid_scene();
    scene.relationships.clear();
    scene.positions = BTreeMap::from([
        ("a".into(), pos(0., 0.)),
        ("b".into(), pos(100., 40.)),
        ("c".into(), pos(0., 600.)),
        ("d".into(), pos(600., 600.)),
    ]);
    let mut shell = shell(cx);
    shell.show(scene);
    // The middle of the overlap (x 100..360, y 40..94); `b` is later in the scene, so it paints on top.
    let from = shell.at(ScenePoint { x: 230., y: 67. });
    shell.drag(from, (40., 0.));

    let dropped: Vec<String> = shell
        .events()
        .into_iter()
        .filter_map(|event| match event {
            DiagramCanvasEvent::TableDropped { id, .. } => Some(id),
            _ => None,
        })
        .collect();
    assert_eq!(dropped, ["b"], "the card on top moved");
    assert_eq!(shell.canvas.read_with(&shell.cx, |c, _| c.scene().positions["a"]), pos(0., 0.), "`a` stayed");
    assert_eq!(shell.selection(), Selection::Table("b".into()));
}

/// Review A2: a card that overlaps another layer's header takes the press, not the layer.
#[gpui_kit::test]
fn card_over_a_layer_header_takes_the_press(cx: &mut TestAppContext) {
    let mut scene = grid_scene();
    scene.relationships.clear();
    scene.layers = vec![layer("L1", &[], pos(500., 100.), 400., 200.)];
    scene.positions = BTreeMap::from([
        ("a".into(), pos(0., 600.)),
        ("b".into(), pos(0., 900.)),
        ("c".into(), pos(450., 80.)),
        ("d".into(), pos(1200., 900.)),
    ]);
    let mut shell = shell(cx);
    shell.show(scene);
    // `c` spans x 450..810, y 80..174; the header is x 502..898, y 102..142. Press in the overlap.
    let from = shell.at(ScenePoint { x: 600., y: 120. });
    shell.drag(from, (30., 0.));

    assert_eq!(shell.count(&DiagramCanvasEvent::LayerDragStarted), 0, "the layer did not move");
    assert!(shell
        .events()
        .iter()
        .any(|event| matches!(event, DiagramCanvasEvent::TableDropped { id, .. } if id == "c")));
    assert_eq!(shell.selection(), Selection::Table("c".into()));
    let layer_rect = shell.canvas.read_with(&shell.cx, |c, _| c.layer_rect("L1")).expect("layer");
    assert_eq!((layer_rect.x, layer_rect.y), (500., 100.));
}

/// Review A3: a card press takes the keyboard focus, as a DOM mousedown blurs a focused input.
#[gpui_kit::test]
fn card_press_takes_the_focus(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    shell.show(grid_scene());
    shell.cx.update(|window, _| window.activate_window());
    shell.settle();
    shell.cx.update(|window, cx| window.blur(cx));
    let handle = shell.pan_zoom().read_with(&shell.cx, |c, _| c.focus_handle().clone());
    assert!(!shell.cx.update(|window, _| handle.is_focused(window)), "the focus was taken away");

    let from = shell.card_center("a");
    shell.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    shell.settle();
    assert!(shell.cx.update(|window, _| handle.is_focused(window)), "the card press focuses the canvas");
    shell.cx.simulate_mouse_up(from, MouseButton::Left, Modifiers::none());
    shell.settle();
}

/// Review A8: an edge that does not touch the dragged card still bends around it live (`edgeObstacles` is a
/// computed every edge reads), and one the card never nears keeps its geometry.
#[gpui_kit::test]
fn drag_reroutes_edges_that_cross_the_moving_card(cx: &mut TestAppContext) {
    let mut scene = grid_scene();
    scene.positions = BTreeMap::from([
        ("a".into(), pos(0., 0.)),
        ("b".into(), pos(1200., 0.)),
        ("c".into(), pos(300., 600.)),
        ("d".into(), pos(1200., 600.)),
    ]);
    scene.relationships = vec![relationship("r1", RelationshipKind::ForeignKey, "a", "b")];
    let mut shell = shell(cx);
    shell.show(scene);
    let before = shell.canvas.read_with(&shell.cx, |c, _| c.edge_geometry("r1").cloned().unwrap());

    // A short hop far from the edge changes nothing for `r1`.
    let (zoom, scale) = (shell.zoom(), shell.rem_scale());
    let from = shell.card_center("c");
    shell.drag(from, (0., -20. * zoom * scale));
    let near = shell.canvas.read_with(&shell.cx, |c, _| c.edge_geometry("r1").cloned().unwrap());
    assert!(Rc::ptr_eq(&before, &near), "a card nowhere near the edge leaves it alone");

    // Up into the edge (y ~ 47): `r1` is re-routed although `c` has no end on it.
    let from = shell.card_center("c");
    shell.drag(from, (0., -500. * zoom * scale));
    let after = shell.canvas.read_with(&shell.cx, |c, _| c.edge_geometry("r1").cloned().unwrap());
    assert!(!Rc::ptr_eq(&before, &after), "the edge is re-routed around the card that crossed it");
}

/// Review A8's helper: a segment (or the polyline inside) touching a rect.
#[test]
fn polyline_rect_intersection() {
    use dbx_gpui::diagram::canvas::polyline_hits_rect;
    use dbx_gpui::widgets::canvas::SceneRect;
    let rect = SceneRect { x: 10., y: 10., w: 20., h: 20. };
    let p = |x: f32, y: f32| ScenePoint { x, y };
    assert!(polyline_hits_rect(&[p(0., 20.), p(100., 20.)], &rect), "passes through");
    assert!(polyline_hits_rect(&[p(15., 15.), p(20., 20.)], &rect), "inside");
    assert!(!polyline_hits_rect(&[p(0., 0.), p(100., 0.)], &rect), "above");
    assert!(!polyline_hits_rect(&[p(0., 40.), p(8., 40.)], &rect), "short of it");
    assert!(!polyline_hits_rect(&[p(20., 20.)], &rect), "a single point has no segment");
}

/// Review A1, pure: vue-flow's `getTransformForBounds` with `padding: 0.15` (`parsePaddings`: `floor((w - w /
/// (1 + p)) / 2)` per side, `zoom = (w - 2 pad) / bounds`) against the canvas's `1 - 2 x fit_padding`. The
/// per-side `floor` is the only difference: under 0.2 % for realistic panes.
#[test]
fn er_fit_padding_matches_vue_flow_get_transform_for_bounds() {
    let vue_flow = |view: f64, bounds: f64| {
        let pad = ((view - view / 1.15) / 2.).floor();
        (view - 2. * pad) / bounds
    };
    for (view, bounds) in [(1400., 2000.), (900., 360.), (1280., 3000.), (700., 420.)] {
        let ours = f64::from(1. - 2. * ER_FIT_PADDING) * view / bounds;
        let theirs = vue_flow(view, bounds);
        assert!(((ours - theirs) / theirs).abs() < 0.003, "{view} / {bounds}: {ours} vs {theirs}");
    }
    // The review's example: 2000 px of content in a 1400 px pane fits at 0.609, not 0.49.
    let ours = f64::from(1. - 2. * ER_FIT_PADDING) * 1400. / 2000.;
    assert!((ours - 0.609).abs() < 0.002, "{ours}");
}
